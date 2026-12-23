//! The decoders' property test (docs/recording-format.md, Every read checks its bytes and
//! bounds): every decoder takes random bytes, every cut of a valid file, flipped bits, and valid
//! files whose counts, lengths, offsets, indices and values were changed with their CRCs made to
//! match, and gives back an error or a valid value, never a panic, and never allocates past the
//! format's bounds. The seed is fixed, so a failure names a case that fails again.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;

use model::programs::Program;

use crate::allocator_count::largest_allocation_in;
use crate::bounds::{RECORD_FIELDS_BYTES, RECORD_HEAD_BYTES};
use crate::column::ColumnFile;
use crate::compression::{Compressor, Decompressor};
use crate::crc::crc32c;
use crate::frames::FramesWriter;
use crate::lines::{CpuLevel, Line, LineCode};
use crate::minute::ids::{self as minute_ids, Column};
use crate::minute::{MINUTE_MAGIC, MinuteEncoder, MinuteFile};
use crate::names::{day_of_date, minute_temp_name, period_temp_name, temporary_parse};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::period::{
    DayBuilder, HourBuilder, Period, PeriodFile, PeriodName, Rank, ids as period_ids,
};
use crate::second::{
    Absence, Attribution, EventKind, MachineValue, PROCESS_READINGS, PROGRAM_UNREAD,
    ProcessIdentity, RESIDENT_BYTES, Second, SecondCoalition, SecondEvent, SecondProcess, Tick,
    USER_NS, Usage,
};
use crate::summary::MEASURES;
use crate::test_files::{
    FACTS_TWO_LEVELS, columns_of, columns_written, minute_with_header, period_with_header,
    sealed_with_firsts,
};
use crate::varint::{Cursor, Writer};

/// The largest single allocation a decoder may make: the room of its decoded file's largest
/// list, which the bounds size.
const ALLOCATION_MAX: usize = 64 * 1024 * 1024;
const CASES: u64 = 400;

/// splitmix64, so the cases follow from the seed alone.
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(bound.max(1)).unwrap()).unwrap()
    }
}

/// Enough names that a file of a few hundred processes names as many Apps.
const NAMES_COUNT: u32 = 1_024;
static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..NAMES_COUNT)
        .map(|entry| format!("tool-{entry}"))
        .collect()
});

fn programs(entry: u32) -> Program<'static> {
    Program {
        executable_name: NAMES[usize::try_from(entry % NAMES_COUNT).unwrap()].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Tool.app".as_slice()),
    }
}

const MINUTE: u64 = 29_000_000;

/// A valid open file of twenty seconds of six processes, with every kind of item.
fn open_file() -> Vec<u8> {
    open_file_of(6)
}

/// A valid open file of twenty seconds of `processes` processes, with every kind of item and the
/// readings of lines of one instance and of many, each counter growing from second to second.
fn open_file_of(processes: u64) -> Vec<u8> {
    let header = OpenHeader {
        run: [3; 16],
        part: 1,
        wall_minute: MINUTE,
        boot: 2,
        retention_offset_ns: 0,
        facts: &FACTS_TWO_LEVELS,
    };
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header, &mut bytes).unwrap();
    let mut second = Second::new();
    for offset in 0..20_u64 {
        second.clear();
        second.tick = Tick {
            tick: offset,
            wall_ns: (MINUTE * 60 + offset * 2) * 1_000_000_000,
            continuous_ns: offset,
            awake_ns: offset,
            elapsed_ns: (offset > 0).then_some(2_000_000_000),
            sources: 3,
        };
        let (machine, _) = crate::lines::tests::full_second();
        let scale = i64::try_from(offset).unwrap() + 1;
        second.machine.extend(
            machine
                .into_iter()
                .filter(|one| LINE_READINGS.contains(&one.series.reading))
                .map(|one| scaled(one, scale)),
        );
        for unique_id in 0..processes {
            second.processes.push(open_file_process(offset, unique_id));
        }
        second.coalitions.push(SecondCoalition {
            coalition: 9,
            program: if offset % 2 == 0 { 3 } else { PROGRAM_UNREAD },
            usage: Usage::read([1; 9]),
        });
        second.events.push(SecondEvent {
            exit: None,
            number: offset,
            kind: EventKind::Start { coalition: 9 },
            identity: second.processes[0].identity,
            program: 0,
        });
        writer.append(&second, programs, &mut bytes).unwrap();
    }
    bytes
}

/// Process `unique_id` of `open_file_of` in the second `offset`, the fourth with its user time
/// withheld and the fifth across an exec.
fn open_file_process(offset: u64, unique_id: u64) -> SecondProcess {
    let mut values = [7; PROCESS_READINGS];
    values[USER_NS] = i64::try_from(offset * unique_id).unwrap();
    values[RESIDENT_BYTES] = i64::try_from(unique_id << 20).unwrap();
    let mut usage = Usage::read(values);
    if unique_id == 4 {
        usage.withhold(USER_NS, Absence::WentBack);
    }
    SecondProcess {
        identity: ProcessIdentity {
            pid: 1,
            unique_id,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: u32::try_from(unique_id).unwrap(),
        usage,
        attribution: if unique_id == 5 {
            Attribution::WithheldAcrossExec
        } else {
            Attribution::App
        },
    }
}

/// The readings of two CPUs' ticks and two fans' speeds, which lines of one instance and of many
/// read. Every line's summaries take one decoder, so the harness holds only these, since each
/// more column multiplies the files the edge-value sweeps read.
static LINE_READINGS: LazyLock<[u16; 5]> = LazyLock::new(|| {
    [
        "cpu_user_ticks",
        "cpu_system_ticks",
        "cpu_nice_ticks",
        "cpu_idle_ticks",
        "fan_rpm",
    ]
    .map(crate::machine::code)
});

/// `one` with a counter or a gauge multiplied by `scale`, and a float left as it is.
fn scaled(mut one: MachineValue, scale: i64) -> MachineValue {
    let reading = crate::machine::machine_reading(one.series.reading).unwrap();
    if reading.kind != crate::machine::Kind::Float {
        one.value *= scale;
    }
    one
}

pub(crate) fn minute_file() -> Vec<u8> {
    minute_file_of(6)
}

/// A valid minute file of `processes` processes, which past a few hundred takes more than the
/// 64 KiB of a reader's first read, so its columns come from loads.
fn minute_file_of(processes: u64) -> Vec<u8> {
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open_file_of(processes).as_slice(), &mut file);
    let mut bytes = Vec::new();
    MinuteEncoder::new().encode(&file, 5, &mut bytes).unwrap();
    bytes
}

fn hour_file() -> Vec<u8> {
    hour_file_of(&minute_file())
}

/// The hour file of minute file `minute`.
fn hour_file_of(minute: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(
            &[minute],
            PeriodName {
                start: MINUTE / 60,
                stamp: 5,
            },
            &mut bytes,
        )
        .unwrap();
    bytes
}

fn day_file() -> Vec<u8> {
    let hour = hour_file();
    let mut bytes = Vec::new();
    DayBuilder::day()
        .build(
            &[hour.as_slice()],
            PeriodName {
                start: MINUTE / 60 / 24,
                stamp: 6,
            },
            &mut bytes,
        )
        .unwrap();
    bytes
}

/// Random bytes, a cut of `valid`, or `valid` with a bit flipped.
pub(crate) fn damaged(valid: &[u8], random: &mut Random) -> Vec<u8> {
    match random.below(3) {
        0 => (0..random.below(4_096))
            .map(|_| random.next().to_le_bytes()[0])
            .collect(),
        1 => valid[..random.below(valid.len())].to_vec(),
        _ => {
            let mut bytes = valid.to_vec();
            let place = random.below(bytes.len());
            bytes[place] ^= 1 << random.below(8);
            bytes
        }
    }
}

/// Changes one byte of `raw` to a value a field could hold at its edge.
fn mutate(raw: &mut [u8], random: &mut Random) {
    if raw.is_empty() {
        return;
    }
    let place = random.below(raw.len());
    raw[place] = match random.below(5) {
        0 => 0,
        1 => 0xFF,
        2 => 0x7F,
        3 => raw[place].wrapping_add(1),
        _ => random.next().to_le_bytes()[0],
    };
}

/// `valid`, an open file, with one byte of one record's decompressed piece changed, and the
/// record compressed and its CRC computed again, so the change reaches the piece's decoder.
fn open_file_mutated(valid: &[u8], random: &mut Random) -> Vec<u8> {
    let mut records = Vec::new();
    let mut offset = 0;
    while offset < valid.len() {
        let length = usize::try_from(u32::from_le_bytes(
            valid[offset..offset + 4].try_into().unwrap(),
        ))
        .unwrap();
        records.push(offset..offset + RECORD_HEAD_BYTES + length);
        offset += RECORD_HEAD_BYTES + length;
    }
    let chosen = records[random.below(records.len())].clone();
    let record = &valid[chosen.clone()];
    let fields = &record[RECORD_HEAD_BYTES..RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES];
    let raw_length = usize::try_from(u32::from_le_bytes(fields[2..6].try_into().unwrap())).unwrap();
    let mut raw = vec![0; raw_length];
    Decompressor::new()
        .decompress(&record[RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES..], &mut raw)
        .unwrap();
    mutate(&mut raw, random);
    let mut frame = vec![0; Compressor::output_bound(raw.len())];
    let frame_length = Compressor::new(1, raw.len().max(1))
        .compress(&raw, &mut frame)
        .unwrap();
    let mut body = fields.to_vec();
    body.extend_from_slice(&frame[..frame_length]);
    let mut rebuilt = valid[..chosen.start].to_vec();
    rebuilt.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
    rebuilt.extend_from_slice(&crc32c(&body).to_le_bytes());
    rebuilt.extend_from_slice(&body);
    rebuilt.extend_from_slice(&valid[chosen.end..]);
    rebuilt
}

/// `valid`, an open file, with byte `place` of record `record`'s decompressed piece set to
/// `value` and the record framed again, none where the piece is shorter.
fn open_file_set(valid: &[u8], record: usize, place: usize, value: u8) -> Option<Vec<u8>> {
    let mut offset = 0;
    for _record in 0..record {
        let length = u32::from_le_bytes(valid.get(offset..offset + 4)?.try_into().ok()?);
        offset += RECORD_HEAD_BYTES + usize::try_from(length).ok()?;
    }
    let length = u32::from_le_bytes(valid.get(offset..offset + 4)?.try_into().ok()?);
    let end = offset + RECORD_HEAD_BYTES + usize::try_from(length).ok()?;
    let fields =
        &valid[offset + RECORD_HEAD_BYTES..offset + RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES];
    let raw_length = usize::try_from(u32::from_le_bytes(fields[2..6].try_into().ok()?)).ok()?;
    if place >= raw_length {
        return None;
    }
    let mut raw = vec![0; raw_length];
    let frame = &valid[offset + RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES..end];
    Decompressor::new().decompress(frame, &mut raw).ok()?;
    raw[place] = value;
    let mut compressed = vec![0; Compressor::output_bound(raw.len())];
    let compressed_length = Compressor::new(1, raw.len())
        .compress(&raw, &mut compressed)
        .ok()?;
    let mut body = fields.to_vec();
    body.extend_from_slice(&compressed[..compressed_length]);
    let mut rebuilt = valid[..offset].to_vec();
    rebuilt.extend_from_slice(&u32::try_from(body.len()).ok()?.to_le_bytes());
    rebuilt.extend_from_slice(&crc32c(&body).to_le_bytes());
    rebuilt.extend_from_slice(&body);
    rebuilt.extend_from_slice(&valid[end..]);
    Some(rebuilt)
}

/// A value at the edge of a varint field: zero, one, the largest of each width a field is read
/// into, and the largest a varint holds, which a sum of two overflows.
fn edge_value(random: &mut Random) -> u64 {
    const EDGES: [u64; 9] = [
        0,
        1,
        0x7F,
        0x80,
        0xFFFF_FFFF,
        0x7FFF_FFFF_FFFF_FFFF,
        0x8000_0000_0000_0000,
        u64::MAX - 1,
        u64::MAX,
    ];
    if random.below(4) == 0 {
        random.next()
    } else {
        EDGES[random.below(EDGES.len())]
    }
}

/// `raw` with one of its varints replaced whole by an edge value, where `raw` is varints alone.
fn varint_mutated(raw: &[u8], random: &mut Random) -> Option<Vec<u8>> {
    let mut cursor = Cursor::new(raw);
    let mut values = Vec::new();
    while !cursor.is_empty() {
        values.push(cursor.unsigned().ok()?);
    }
    if values.is_empty() {
        return None;
    }
    let chosen = random.below(values.len());
    values[chosen] = edge_value(random);
    let mut mutated = vec![0_u8; values.len() * 10];
    let mut writer = Writer::new(&mut mutated);
    for value in values {
        writer.unsigned(value).ok()?;
    }
    let length = writer.length();
    mutated.truncate(length);
    Some(mutated)
}

/// `valid`, a minute or hour file, written again with one column's decompressed bytes, one of
/// its varints, its value count or one byte of the header's fields changed, every CRC made to
/// match.
pub(crate) fn column_file_mutated(valid: &[u8], magic: [u8; 8], random: &mut Random) -> Vec<u8> {
    let (mut columns, mut fields) = columns_of(valid, magic);
    let chosen = random.below(columns.len());
    match random.below(4) {
        0 => mutate(&mut columns[chosen].bytes, random),
        3 => {
            if let Some(mutated) = varint_mutated(&columns[chosen].bytes, random) {
                columns[chosen].bytes = mutated;
            }
        }
        1 => {
            let count = &mut columns[chosen].count;
            *count = match random.below(3) {
                0 => count.wrapping_add(1),
                1 => count.wrapping_sub(1),
                _ => u32::try_from(random.below(1 << 21)).unwrap(),
            };
        }
        _ => mutate(&mut fields, random),
    }
    columns_written(&(columns, fields), magic).unwrap_or_else(|| valid.to_vec())
}

/// Every file made from `valid` by setting one of the first bytes of one column to a value at a
/// field's edge, or its value count one off, for a sweep that reaches every column's decoder,
/// each with the id of the column it changed.
pub(crate) fn column_files_swept(valid: &[u8], magic: [u8; 8]) -> Vec<(u64, Vec<u8>)> {
    column_files_swept_of(valid, magic, |_| true)
}

/// The files `column_files_swept` makes from `valid` by changing a column whose id `wanted` takes.
fn column_files_swept_of(
    valid: &[u8],
    magic: [u8; 8],
    wanted: impl Fn(u64) -> bool,
) -> Vec<(u64, Vec<u8>)> {
    let columns = columns_of(valid, magic);
    let mut files = Vec::new();
    for column in 0..columns.0.len() {
        let id = columns.0[column].id;
        if !wanted(id) {
            continue;
        }

        for place in 0..columns.0[column].bytes.len().min(12) {
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let mut changed = columns.clone();
                changed.0[column].bytes[place] = value;
                files.extend(columns_written(&changed, magic).map(|bytes| (id, bytes)));
            }
        }
        for count in [1, -1] {
            let mut changed = columns.clone();
            changed.0[column].count = changed.0[column].count.wrapping_add_signed(count);
            files.extend(columns_written(&changed, magic).map(|bytes| (id, bytes)));
        }
    }
    files
}

/// `valid`, a minute file, with one of its header's spans' totals set to an edge value, every
/// CRC made to match, so values whose sums overflow reach every reader and build.
fn minute_header_mutated(valid: &[u8], random: &mut Random) -> Vec<u8> {
    let (span, seconds, value) = (random.below(7), random.below(2) == 0, edge_value(random));
    minute_with_header(valid, |header| {
        let totals = &mut header.spans[span];
        if seconds {
            totals.seconds = value;
        } else {
            totals.elapsed_ns = value;
        }
    })
}

/// `valid`, an hour file, with one span's totals of one level set to an edge value, every CRC
/// made to match.
fn hour_header_mutated(valid: &[u8], random: &mut Random) -> Vec<u8> {
    let (level, seconds, value) = (random.below(2), random.below(2) == 0, edge_value(random));
    let place = random.next();
    period_with_header(valid, Period::Hour, |header| {
        let spans = &mut header.totals[level];
        let at = usize::try_from(place % u64::try_from(spans.len()).unwrap()).unwrap();
        if seconds {
            spans[at].seconds = value;
        } else {
            spans[at].elapsed_ns = value;
        }
    })
}

/// Runs `decode` on `bytes` and fails the test where it panics or allocates past the bound.
pub(crate) fn survives(case: u64, bytes: &[u8], decode: impl FnOnce(&[u8])) {
    let mut panicked = None;
    let largest = largest_allocation_in(|| {
        panicked = catch_unwind(AssertUnwindSafe(|| decode(bytes))).err();
    });

    assert!(panicked.is_none(), "case {case} panicked");
    assert!(
        largest <= ALLOCATION_MAX,
        "case {case} allocated {largest} bytes at once"
    );
}

/// Checks that a decoded file holds only valid values: every index within its table, every
/// second's ranges within its lists and in order, and every bound kept.
fn decoded_valid(file: &DecodedFile) {
    let in_table = |index: u32, length: usize| usize::try_from(index).unwrap() < length;
    assert!(file.seconds.len() <= crate::bounds::SECONDS_MAX);
    for program in file
        .tables
        .processes
        .iter()
        .filter_map(|process| process.program)
    {
        assert!(in_table(program, file.tables.programs.len()));
    }
    for program in file
        .tables
        .coalitions
        .iter()
        .filter_map(|coalition| coalition.program)
    {
        assert!(in_table(program, file.tables.programs.len()));
    }
    for row in &file.process_rows {
        assert!(in_table(row.process, file.tables.processes.len()));
    }
    for row in &file.coalition_rows {
        assert!(in_table(row.coalition, file.tables.coalitions.len()));
    }
    for event in &file.events {
        assert!(in_table(event.process, file.tables.processes.len()));
    }
    for label in &file.tables.labels {
        assert!(label.text.start <= label.text.end);
        assert!(usize::try_from(label.text.end).unwrap() <= file.tables.label_text.len());
    }
    let mut ends = [0_u32; 4];
    for second in &file.seconds {
        let ranges = [
            &second.machine,
            &second.processes,
            &second.coalitions,
            &second.events,
        ];
        for (end, range) in ends.iter_mut().zip(ranges) {
            assert_eq!(range.start, *end);
            assert!(range.start <= range.end);
            *end = range.end;
        }
    }
    let lengths = [
        file.machine.len(),
        file.process_rows.len(),
        file.coalition_rows.len(),
        file.events.len(),
    ];
    for (end, length) in ends.iter().zip(lengths) {
        assert_eq!(usize::try_from(*end).unwrap(), length);
    }
}

fn minute_readers(bytes: &[u8]) {
    let Ok(mut minute) = MinuteFile::read(bytes) else {
        return;
    };
    let ids: Vec<u64> = minute
        .columns()
        .entries()
        .iter()
        .map(|entry| entry.id)
        .collect();
    if minute.load(bytes, &ids).is_err() {
        return;
    }
    let mut whole = DecodedFile::new();
    if minute.decode_whole(bytes, &mut whole).is_ok() {
        decoded_valid(&whole);
    }
    let lines: Vec<LineCode> = minute.line_codes().collect();
    for line in [LineCode::of(1).unwrap()].into_iter().chain(lines) {
        if let Ok(summaries) = minute.summaries(bytes, line) {
            assert!(summaries.len() <= crate::lines::LINES_MAX);
            for (instance, summaries) in &summaries {
                summaries_valid(line, *instance, summaries);
            }
        }
    }
    let apps = minute.apps(bytes).map_or(0, |apps| apps.len());
    let groups = minute.groups(bytes, apps).map_or(0, |groups| groups.len());
    for measure in 0..MEASURES.len() {
        for (owners, by_group) in [(apps, false), (groups, true)] {
            if let Ok(summaries) = minute.app_summaries(bytes, (measure, by_group), owners) {
                assert_eq!(summaries.len(), owners);
            }
        }
    }
    for measure in 0..MEASURES.len() {
        group_seconds_valid(&mut minute, bytes, (measure, groups), &ids);
    }
}

/// Reads the column of the process groups' seconds under measure `measure` of a minute file of
/// `groups` groups whose columns are `ids`, for every group and for the middle third of them, as
/// a chart of one App reads its groups, and checks that a column read whole hands back, for the
/// rows of the middle third, the seconds the read of those rows alone does.
fn group_seconds_valid(
    minute: &mut MinuteFile,
    bytes: &[u8],
    (measure, groups): (usize, usize),
    ids: &[u64],
) {
    let rows = groups / 3..groups * 2 / 3; // Floors.
    let whole = group_seconds_handed(minute, bytes, (measure, groups), 0..groups, ids);
    let alone = group_seconds_handed(minute, bytes, (measure, groups), rows.clone(), ids);

    if let Some(whole) = whole {
        let of_rows: Vec<_> = whole
            .into_iter()
            .filter(|(group, _, _)| rows.contains(group))
            .collect();
        assert_eq!(alone, Some(of_rows));
    }
}

/// The seconds a read of the process groups' seconds under measure `measure` hands back for the
/// rows `rows` of `groups` groups, each checked against what a seal writes, and none where the
/// read refused the column. A refused column is an outcome the property allows, and a panic is
/// not, but a refused column hands back no second.
fn group_seconds_handed(
    minute: &mut MinuteFile,
    bytes: &[u8],
    (measure, groups): (usize, usize),
    rows: std::ops::Range<usize>,
    ids: &[u64],
) -> Option<Vec<(usize, usize, crate::summary::AppSecond)>> {
    let seconds = minute.header().seconds;
    let mut handed = Vec::new();
    let each = |group: usize, second: usize, one: crate::summary::AppSecond| {
        let members = u64::from(one.known) + u64::from(one.unknown);
        assert!(rows.contains(&group));
        assert!(second < seconds);
        assert!(members >= 1);
        assert!(members <= u64::try_from(crate::bounds::SECOND_PROCESSES_MAX).unwrap());
        assert!(one.known_sum.unsigned_abs() <= crate::bounds::MINUTE_SUM_MAX);
        if one.known == 0 {
            assert_eq!(one.known_sum, 0);
        }
        handed.push((group, second, one));
    };
    if minute
        .group_seconds_rows(bytes, measure, groups, rows.clone(), each)
        .is_err()
    {
        assert!(handed.is_empty());
        return None;
    }

    assert!(ids.contains(&crate::minute::ids::group_seconds(measure)));
    Some(handed)
}

/// Checks that summaries a reader hands back of `line` are of an instance it has, and that each
/// one's mean and highest are finite and none lacks one of the two.
fn summaries_valid(line: LineCode, instance: u32, summaries: &[crate::summary::LineSummary]) {
    assert!(line.has(instance));
    for summary in summaries {
        assert_eq!(summary.mean().is_some(), summary.high.is_some());
        assert!(summary.mean().is_none_or(f64::is_finite));
        assert!(summary.high.is_none_or(|high| high.value.is_finite()));
    }
}

/// Reads a minute file as a chart's read does, through `minute`, the reader the files before it
/// went through: the whole-Mac values of two of the file's readings and its labels, of which a
/// refusal leaves none, and each whole-Mac summary handed one at a time, which must be what the
/// decoder of a whole column gives.
fn minute_read_path(minute: &mut MinuteFile, bytes: &[u8]) {
    if minute.reread(bytes).is_err() {
        return;
    }
    let asked = [LINE_READINGS[0], LINE_READINGS[4]];
    let mut file = DecodedFile::new();
    if let Ok(refused) = minute.decode_machine(bytes, &mut file, &asked) {
        decoded_valid(&file);
        assert!(refused.iter().all(|reading| asked.contains(reading)));
        for value in &file.machine {
            assert!(asked.contains(&value.series.reading));
            assert!(!refused.contains(&value.series.reading));
        }
        if minute.decode_labels(bytes, &mut file).is_ok() {
            decoded_valid(&file);
        } else {
            assert!(file.tables.labels.is_empty());
            assert!(file.tables.label_text.is_empty());
        }
    }
    let lines: Vec<LineCode> = minute.line_codes().collect();
    for line in [LineCode::of(1).unwrap()].into_iter().chain(lines) {
        let mut handed = Vec::new();
        let each = minute.summaries_each(bytes, line, |instance, span, summary| {
            handed.push((instance, span, *summary));
        });
        let whole = minute.summaries(bytes, line).map(|summaries| {
            summaries
                .into_iter()
                .flat_map(|(instance, spans)| {
                    spans
                        .into_iter()
                        .enumerate()
                        .map(move |(span, summary)| (instance, span, summary))
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(each.map(|()| handed), whole);
    }
}

/// Reads an hour or a day file as a chart's read does, through `reader`, the reader the files
/// before it went through: its runs, and each level's whole-Mac summaries handed one at a time,
/// which must be what the decoder of a whole column gives.
fn period_read_path(reader: &mut PeriodFile, bytes: &[u8]) {
    if reader.reread(bytes).is_err() {
        return;
    }
    let period = reader.period();
    let Ok(runs) = reader.runs(bytes) else {
        return;
    };
    for &level in period.levels() {
        let held: Vec<LineCode> = reader.line_codes(level).collect();
        let read = [LineCode::of(1).unwrap(), LineCode::of(50).unwrap()];
        for line in read.into_iter().chain(held) {
            period_summaries_each_valid(reader, bytes, (level, line), runs.len());
        }
    }
}

/// Checks that the summaries of `line` at `level` that `reader` hands one at a time, of a
/// period of `runs` runs, fall in its spans and runs and are what the decoder of a whole column
/// gives, and that a refused column hands none.
fn period_summaries_each_valid(
    reader: &mut PeriodFile,
    bytes: &[u8],
    (level, line): (crate::level::Level, LineCode),
    runs: usize,
) {
    let period = reader.period();
    let mut handed = Vec::new();
    let each = reader.summaries_each(bytes, level, line, |instance, span, summary| {
        handed.push((instance, span, *summary));
    });
    if each.is_ok() {
        for (_, span, summary) in &handed {
            assert!(*span < period.spans(level));
            if let Some(high) = summary.high {
                name_in_period(period, high.name, runs);
            }
        }
    }
    let whole = reader.summaries(bytes, level, line).map(|summaries| {
        summaries
            .into_iter()
            .flat_map(|(instance, spans)| {
                spans
                    .into_iter()
                    .enumerate()
                    .map(move |(span, summary)| (instance, span, summary))
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(each.map(|()| handed), whole);
}

/// Checks that a kept reading's name falls in the period and in its run table.
fn name_in_period(period: Period, name: crate::summary::Name, runs: usize) {
    assert!(u64::from(name.offset) < period.seconds());
    assert!(usize::try_from(name.run).unwrap() < runs);
}

/// Reads an hour or a day file through every reader: each level's whole-Mac summaries, its
/// tables, every measure's summaries whole, and the first rows of each measure's frames alone.
fn period_readers(period: Period, bytes: &[u8]) {
    let Ok(mut file) = PeriodFile::read(bytes, period) else {
        return;
    };
    let ids: Vec<u64> = file
        .columns()
        .entries()
        .iter()
        .map(|entry| entry.id)
        .collect();
    if file.load(bytes, &ids).is_err() {
        return;
    }
    let runs = file.header().runs;
    tables_read(&mut file, bytes);
    for &level in period.levels() {
        let spans = period.spans(level);
        let held: Vec<LineCode> = file.line_codes(level).collect();
        let read = [LineCode::of(1).unwrap(), LineCode::of(50).unwrap()];
        for line in read.into_iter().chain(held) {
            if let Ok(summaries) = file.summaries(bytes, level, line) {
                for (instance, summaries) in &summaries {
                    assert_eq!(summaries.len(), spans);
                    summaries_valid(line, *instance, summaries);
                    for summary in summaries {
                        if let Some(high) = summary.high {
                            name_in_period(period, high.name, runs);
                        }
                    }
                }
            }
        }
        for measure in 0..MEASURES.len() {
            for groups in [false, true] {
                let owners = if groups {
                    file.header().groups
                } else {
                    file.header().apps
                };
                if let Ok(summaries) = file.owner_summaries(bytes, level, (measure, groups)) {
                    assert_eq!(summaries.len(), owners);
                    for summary in summaries.iter().flatten().flatten() {
                        if let Some(high) = summary.high {
                            name_in_period(period, high.name, runs);
                        }
                    }
                }
                let ranks = file
                    .ranks(bytes, level, (measure, groups))
                    .ok()
                    .and_then(|ranks| ranks.get(..spans).map(<[Rank]>::to_vec));
                let frames = file.frames_index(bytes, level, (measure, groups));
                if let (Some(ranks), Ok(frames)) = (ranks, frames)
                    && file.frames_load(bytes, frames, [0, 1].into_iter()).is_ok()
                {
                    if let Ok(details) = file.details(bytes, frames, 0, &ranks) {
                        assert_eq!(details.len(), spans);
                        for high in details.iter().filter_map(|detail| detail.high) {
                            name_in_period(period, high.name, runs);
                        }
                    }
                }
            }
        }
    }
}

/// `valid`, an hour or day file, with one byte of one row of one frames column changed, every
/// row framed again and the index and every CRC made to match, so the change reaches the row's
/// decoder.
fn frames_row_mutated(valid: &[u8], magic: [u8; 8], random: &mut Random) -> Vec<u8> {
    let (mut columns, fields) = columns_of(valid, magic);
    let frames_columns: Vec<usize> = (0..columns.len())
        .filter(|&place| columns[place].frames.is_some())
        .collect();
    let chosen = frames_columns[random.below(frames_columns.len())];
    let mut cursor = Cursor::new(&columns[chosen - 1].bytes);
    let index: Vec<u64> = (0..columns[chosen - 1].count)
        .map(|_| cursor.unsigned().unwrap())
        .collect();
    let mut rows: Vec<(Vec<u8>, usize)> = Vec::new();
    let mut at = 0;
    for row in index.chunks(5) {
        let stored = &columns[chosen].bytes[at..at + usize::try_from(row[1]).unwrap()];
        at += stored.len();
        let mut raw = vec![0; usize::try_from(row[2]).unwrap()];
        if row[0] == 0 {
            raw.copy_from_slice(stored);
        } else {
            Decompressor::new().decompress(stored, &mut raw).unwrap();
        }
        rows.push((raw, usize::try_from(row[3]).unwrap()));
    }
    if rows.is_empty() {
        return valid.to_vec();
    }
    let row = random.below(rows.len());
    mutate(&mut rows[row].0, random);
    let mut frames = FramesWriter::new();
    for (raw, count) in &rows {
        frames
            .frame(|values| {
                values.bytes(raw)?;
                Ok(*count)
            })
            .unwrap();
    }
    let mut raw_index = vec![0_u8; 64 * frames.rows().len() + 16];
    let mut writer = Writer::new(&mut raw_index);
    for row in frames.rows() {
        for value in [
            u64::from(row.stored),
            u64::from(row.stored_bytes),
            u64::from(row.decompressed_bytes),
            u64::from(row.value_count),
            u64::from(row.crc),
        ] {
            writer.unsigned(value).unwrap();
        }
    }
    let length = writer.length();
    raw_index.truncate(length);
    columns[chosen - 1].bytes = raw_index;
    columns[chosen].bytes = frames.stored().to_vec();
    columns[chosen].count = u32::try_from(frames.value_count()).unwrap();
    columns[chosen].frames = Some(u32::try_from(frames.decompressed_bytes()).unwrap());
    columns_written(&(columns, fields), magic).unwrap_or_else(|| valid.to_vec())
}

/// Reads a period's run, App and process group tables, and checks each against its header and
/// each group against the App table.
fn tables_read(file: &mut PeriodFile, bytes: &[u8]) {
    if let Ok(runs) = file.runs(bytes) {
        assert_eq!(runs.len(), file.header().runs);
    }
    if let Ok(apps) = file.apps(bytes) {
        assert_eq!(apps.len(), file.header().apps);
    }
    if let Ok(groups) = file.groups(bytes) {
        assert_eq!(groups.len(), file.header().groups);
        for (app, _) in &groups {
            assert!(usize::try_from(*app).unwrap() < file.header().apps);
        }
    }
}

/// Random, cut and flipped files, files with a column or a frame rewritten, and the sweep of
/// every column's edge values, of `valid`, an hour or day file, each read through every reader.
fn period_files_survive(period: Period, valid: &[u8], seed: u64) {
    let mut random = Random(seed);
    let magic = period.magic();
    let mut reader = PeriodFile::with_room(period);

    for case in 0..CASES {
        let bytes = match random.below(3) {
            0 => damaged(valid, &mut random),
            1 => column_file_mutated(valid, magic, &mut random),
            _ => frames_row_mutated(valid, magic, &mut random),
        };

        survives(case, &bytes, |bytes| {
            period_readers(period, bytes);
            period_read_path(&mut reader, bytes);
        });
    }
    for (case, (id, bytes)) in column_files_swept(valid, magic).iter().enumerate() {
        survives(u64::try_from(case).unwrap(), bytes, |bytes| {
            period_column_reader(period, bytes, *id);
        });
    }
}

/// Reads an hour or day file through the reader of column `id` alone, and its header.
fn period_column_reader(period: Period, bytes: &[u8], id: u64) {
    use crate::period::ids;

    let Ok(mut file) = PeriodFile::read(bytes, period) else {
        return;
    };
    let runs = file.header().runs;
    match id {
        ids::RUNS | ids::APPS | ids::GROUPS => tables_read(&mut file, bytes),
        _ => {
            let Some(level) = ids::level_of(id) else {
                return;
            };
            let section = (id >> 48) & 0xFF;
            if section == 1 {
                let (line, _) = ids::line_of(level, id).unwrap();
                if let Ok(summaries) = file.summaries(bytes, level, line) {
                    for summary in summaries.iter().flat_map(|(_, spans)| spans) {
                        if let Some(high) = summary.high {
                            name_in_period(period, high.name, runs);
                        }
                    }
                }
                period_summaries_each_valid(&mut file, bytes, (level, line), runs);
                return;
            }
            let measure = (usize::try_from((id >> 8) & 0xFF).unwrap(), section == 3);
            if let Ok(summaries) = file.owner_summaries(bytes, level, measure) {
                for summary in summaries.iter().flatten().flatten() {
                    if let Some(high) = summary.high {
                        name_in_period(period, high.name, runs);
                    }
                }
            }
            let spans = period.spans(level);
            let ranks = file
                .ranks(bytes, level, measure)
                .ok()
                .and_then(|ranks| ranks.get(..spans).map(<[Rank]>::to_vec));
            let frames = file.frames_index(bytes, level, measure);
            if let (Some(ranks), Ok(frames)) = (ranks, frames)
                && file.frames_load(bytes, frames, [0].into_iter()).is_ok()
            {
                if let Ok(details) = file.details(bytes, frames, 0, &ranks) {
                    assert_eq!(details.len(), spans);
                }
            }
        }
    }
}

#[test]
fn the_open_file_reader_survives_any_bytes() {
    // Goal: recovery reads any file a crash, a disk or a hand left in `open/` without a panic,
    // and keeps only valid seconds.
    // Method: read random, cut, flipped and re-framed mutated files from a fixed seed.
    let valid = open_file();
    let mut random = Random(0x0BE1);
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::new();

    for case in 0..CASES {
        let bytes = if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            open_file_mutated(&valid, &mut random)
        };

        survives(case, &bytes, |bytes| {
            let recovered = reader.read(bytes, &mut file);
            assert!(recovered.whole_length <= u64::try_from(bytes.len()).unwrap());
            decoded_valid(&file);
        });
    }
}

#[test]
fn the_open_file_reader_survives_every_item_s_edge_values() {
    // Goal: every item's decoder, not only those a random case happens to reach, refuses or
    // reads values at a field's edge, behind a CRC that matches.
    // Method: set every byte of the first three seconds' pieces to each edge value in turn,
    // frame the piece again, and read each file.
    let valid = open_file();
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::new();
    let mut case = 0;

    for record in 1..4 {
        for place in 0..4_096 {
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let Some(bytes) = open_file_set(&valid, record, place, value) else {
                    continue;
                };
                case += 1;
                survives(case, &bytes, |bytes| {
                    reader.read(bytes, &mut file);
                    decoded_valid(&file);
                });
            }
        }
    }

    assert!(case > 1_000);
}

#[test]
fn the_minute_file_readers_survive_any_bytes() {
    // Goal: a minute file opened through File > Open Recording, however crafted, gives a gap or
    // valid readings, never a panic.
    // Method: read random, cut, flipped and rewritten mutated files through every reader.
    let valid = minute_file();
    let mut random = Random(0x31A7);
    let mut minute = MinuteFile::with_room();

    for case in 0..CASES {
        let bytes = if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            column_file_mutated(&valid, MINUTE_MAGIC, &mut random)
        };

        survives(case, &bytes, |bytes| {
            minute_readers(bytes);
            minute_read_path(&mut minute, bytes);
        });
    }
}

#[test]
fn the_minute_file_readers_survive_every_column_s_edge_values() {
    // Goal: every column's decoder, not only those a random case happens to reach, refuses or
    // reads values at a field's edge.
    // Method: sweep the first bytes of every column through edge values, and every value count
    // one off, and read each file through every reader.
    let files = column_files_swept(&minute_file(), MINUTE_MAGIC);
    let mut minute = MinuteFile::with_room();

    for (case, (_, bytes)) in files.iter().enumerate() {
        survives(u64::try_from(case).unwrap(), bytes, |bytes| {
            minute_readers(bytes);
            minute_read_path(&mut minute, bytes);
        });
    }
}

#[test]
fn the_hour_file_readers_survive_any_bytes() {
    // Goal: an hour file, however crafted, gives a gap or its summaries, never a panic.
    // Method: read random, cut, flipped and rewritten mutated files, files with one frame's row
    // mutated behind its CRC, and the sweep of every column's edge values through every reader.
    period_files_survive(Period::Hour, &hour_file(), 0x40C5);
}

#[test]
fn the_day_file_readers_survive_any_bytes() {
    // Goal: a day file, however crafted, gives a gap or its summaries, never a panic.
    // Method: as for an hour file.
    period_files_survive(Period::Day, &day_file(), 0xDA7E);
}

#[test]
fn the_readers_survive_every_edge_value_of_a_line_of_first_readings() {
    // Goal: the decoder of the lines Flightdeck 0.7.3 and before sealed, which kept a first
    // reading in place of a sum, refuses or reads values at a field's edge.
    // Method: write a minute, an hour and a day in that form, sweep the first bytes of each of
    // their line columns through edge values, and every value count one off, and read each file.
    let minute = sealed_with_firsts(&minute_file(), None, 7.0);
    let minutes = column_files_swept_of(&minute, MINUTE_MAGIC, |id| {
        matches!(minute_ids::column_of(id), Some(Column::LineSummary { .. }))
    });
    let mut reader = MinuteFile::with_room();

    assert!(!minutes.is_empty());
    for (case, (_, bytes)) in minutes.iter().enumerate() {
        survives(u64::try_from(case).unwrap(), bytes, |bytes| {
            minute_read_path(&mut reader, bytes);
        });
    }
    for (period, valid) in [(Period::Hour, hour_file()), (Period::Day, day_file())] {
        let older = sealed_with_firsts(&valid, Some(period), 7.0);
        let files = column_files_swept_of(&older, period.magic(), |id| {
            let mut levels = period.levels().iter();
            levels.any(|&level| period_ids::line_of(level, id).is_some())
        });
        assert!(!files.is_empty());
        for (case, (id, bytes)) in files.iter().enumerate() {
            survives(u64::try_from(case).unwrap(), bytes, |bytes| {
                period_column_reader(period, bytes, *id);
            });
        }
    }
}

#[test]
fn the_readers_survive_files_past_their_first_read() {
    // Goal: the loads that read the columns past a reader's first 64 KiB, at offsets a file
    // gives, refuse a crafted file as the first read does.
    // Method: mutate a minute file of 800 processes, and its hour, both past 64 KiB, and read
    // each through every reader, which loads every column first.
    let minute = minute_file_of(800);
    let hour = hour_file_of(&minute);
    assert!(minute.len() > crate::bounds::FIRST_READ_BYTES);
    assert!(hour.len() > crate::bounds::FIRST_READ_BYTES);
    let mut random = Random(0xB16F);
    let mut minute_reader = MinuteFile::with_room();
    let mut hour_reader = PeriodFile::with_room(Period::Hour);

    for case in 0..CASES / 40 {
        let bytes = match random.below(3) {
            0 => damaged(&minute, &mut random),
            1 => column_file_mutated(&minute, MINUTE_MAGIC, &mut random),
            _ => minute_header_mutated(&minute, &mut random),
        };
        survives(case, &bytes, |bytes| {
            minute_readers(bytes);
            minute_read_path(&mut minute_reader, bytes);
        });
        let bytes = column_file_mutated(&hour, Period::Hour.magic(), &mut random);
        survives(case, &bytes, |bytes| {
            period_readers(Period::Hour, bytes);
            period_read_path(&mut hour_reader, bytes);
        });
    }
}

#[test]
fn the_seal_survives_any_open_file() {
    // Goal: the seal of whatever a crash, a disk or a hand left in `open/` writes a minute every
    // reader takes, or refuses it, never a panic, so recovery never aborts the recording.
    // Method: read random, cut, flipped and re-framed mutated open files, seal what reads both
    // from the whole decoded minute and, as the recording process does, from the tables and
    // passes over the bytes, and read each minute back.
    let valid = open_file();
    let mut random = Random(0x5EA1);
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::new();
    let mut tables = OpenTables::new();
    let mut encoder = MinuteEncoder::new();
    let mut sealed = Vec::new();

    for case in 0..CASES {
        let bytes = if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            open_file_mutated(&valid, &mut random)
        };

        survives(case, &bytes, |bytes| {
            reader.read(bytes, &mut file);
            if file.seconds.is_empty() {
                return;
            }
            sealed.clear();
            if encoder.encode(&file, 5, &mut sealed).is_ok() {
                assert!(MinuteFile::read(sealed.as_slice()).is_ok());
            }
            reader.read_tables(bytes, &mut tables);
            sealed.clear();
            if encoder
                .encode_open(&tables, &mut reader, bytes, 5, &mut sealed)
                .is_ok()
            {
                assert!(MinuteFile::read(sealed.as_slice()).is_ok());
            }
        });
    }
}

#[test]
fn the_hour_build_survives_any_minute_files() {
    // Goal: a build over any minute files, a crafted one among them, writes an hour every reader
    // takes or fails, never a panic, and leaves out what fails its checks.
    // Method: build an hour of a valid minute and a damaged, rewritten or header-mutated copy of
    // another minute, and read the hour back.
    let valid = minute_file();
    let other = minute_with_header(&valid, |header| header.wall_minute += 1);
    hour_build_survives(&valid, &other, 0x4B1D);
}

#[test]
fn the_hour_build_survives_any_minute_files_of_first_readings() {
    // Goal: as for any minute files, an hour's build over those Flightdeck 0.7.3 sealed, which
    // kept a line's first reading in place of its sum.
    // Method: as for any minute files, with the damage done to a minute in that form.
    let valid = minute_file();
    let other = minute_with_header(&valid, |header| header.wall_minute += 1);
    hour_build_survives(&valid, &sealed_with_firsts(&other, None, 7.0), 0x4F73);
}

/// Builds an hour of `valid` and damaged copies of `other`, minute files of one hour, and reads
/// each hour back.
fn hour_build_survives(valid: &[u8], other: &[u8], seed: u64) {
    let mut random = Random(seed);
    let mut builder = HourBuilder::hour();
    let mut hour = Vec::new();

    for case in 0..CASES {
        let bytes = match random.below(3) {
            0 => damaged(other, &mut random),
            1 => column_file_mutated(other, MINUTE_MAGIC, &mut random),
            _ => minute_header_mutated(other, &mut random),
        };

        survives(case, &bytes, |bytes| {
            hour.clear();
            let built = builder.build(
                &[valid, bytes],
                PeriodName {
                    start: MINUTE / 60,
                    stamp: 5,
                },
                &mut hour,
            );
            if built.is_ok() {
                assert!(PeriodFile::read(hour.as_slice(), Period::Hour).is_ok());
            }
        });
    }
}

#[test]
fn the_day_build_survives_any_hour_files() {
    // Goal: as for an hour, a day's build over any hour files.
    // Method: build a day of a valid hour and a damaged, rewritten, frame-mutated or
    // header-mutated copy of another hour, and read the day back.
    let valid = hour_file();
    let other = period_with_header(&valid, Period::Hour, |header| header.start += 1);
    day_build_survives(&valid, &other, 0xDA75);
}

#[test]
fn the_day_build_survives_any_hour_files_of_first_readings() {
    // Goal: as for any hour files, a day's build over those Flightdeck 0.7.3 built, which kept a
    // line's first reading in place of its sum.
    // Method: as for any hour files, with the damage done to an hour in that form.
    let valid = hour_file();
    let other = period_with_header(&valid, Period::Hour, |header| header.start += 1);
    let other = sealed_with_firsts(&other, Some(Period::Hour), 7.0);
    day_build_survives(&valid, &other, 0xD073);
}

/// Builds a day of `valid` and damaged copies of `other`, hour files of one day, and reads each
/// day back.
fn day_build_survives(valid: &[u8], other: &[u8], seed: u64) {
    let magic = Period::Hour.magic();
    let mut random = Random(seed);
    let mut builder = DayBuilder::day();
    let mut day = Vec::new();

    for case in 0..CASES {
        let bytes = match random.below(4) {
            0 => damaged(other, &mut random),
            1 => column_file_mutated(other, magic, &mut random),
            2 => frames_row_mutated(other, magic, &mut random),
            _ => hour_header_mutated(other, &mut random),
        };

        survives(case, &bytes, |bytes| {
            day.clear();
            let built = builder.build(
                &[valid, bytes],
                PeriodName {
                    start: MINUTE / 60 / 24,
                    stamp: 6,
                },
                &mut day,
            );
            if built.is_ok() {
                assert!(PeriodFile::read(day.as_slice(), Period::Day).is_ok());
            }
        });
    }
}

#[test]
fn the_mutations_reach_past_the_crcs() {
    // Goal: the property test exercises the decoders behind the CRCs, so most mutated files must
    // still pass the container's checks and reach the column decoders.
    // Method: mutate a minute file a hundred times and count those whose container reads.
    let valid = minute_file();
    let mut random = Random(7);

    let reached = (0..100)
        .filter(|_| {
            let bytes = column_file_mutated(&valid, MINUTE_MAGIC, &mut random);
            bytes != valid
                && ColumnFile::new()
                    .read(bytes.as_slice(), MINUTE_MAGIC)
                    .is_ok()
        })
        .count();

    assert!(
        reached > 50,
        "{reached} of 100 mutated files reached the decoders"
    );
}

#[test]
fn the_files_the_damage_starts_from_hold_lines_of_one_instance_and_of_many() {
    // Goal: the damaged minute, hour and day files reach the decoder of the lines' summaries,
    // which only a file that holds them can, for a line of one instance and for lines of many.
    // Method: the line codes each valid file's summaries name, at every level, against the
    // codes of the CPU and fan lines its readings make.
    let minute = minute_file();
    let hour = hour_file();
    let day = day_file();
    let expected: std::collections::BTreeSet<u16> = [
        Line::CpuBusy,
        Line::CpuLevelBusy(CpuLevel::Fastest),
        Line::LogicalCpus,
        Line::LogicalCpuBusy(0),
        Line::FanSpeed(0),
        Line::FanMean,
    ]
    .iter()
    .map(|line| line.code())
    .collect();

    let line_codes = |lines: &mut dyn Iterator<Item = LineCode>| {
        lines
            .map(LineCode::code)
            .collect::<std::collections::BTreeSet<u16>>()
    };
    let mut held = vec![(
        "minute".to_owned(),
        line_codes(&mut MinuteFile::read(minute.as_slice()).unwrap().line_codes()),
    )];
    for (period, bytes) in [(Period::Hour, &hour), (Period::Day, &day)] {
        let file = PeriodFile::read(bytes.as_slice(), period).unwrap();
        for &level in period.levels() {
            let codes = line_codes(&mut file.line_codes(level));
            held.push((format!("{period:?} {level:?}"), codes));
        }
    }

    for (file, codes) in &held {
        assert!(expected.is_subset(codes), "{file} holds {codes:?}");
    }
}

#[test]
fn the_name_parser_survives_any_names() {
    // Goal: a listing's every name, however a hand or a damaged disk made it, parses or is
    // skipped, never a panic.
    // Method: parse names and directories built from a name's characters and multibyte ones,
    // from a fixed seed, and valid names with one character changed.
    const PIECES: [&str; 14] = [
        "1", "9", "0", "-", "Z", "Z-", ".minute", ".hour", ".day", ".open", "day-", "é", "ab", "∂",
    ];
    let mut random = Random(0x4A3E);
    let valid = [
        (
            "2026-12-01",
            "13-04Z-0123456789abcdef0123456789abcdef-6-17.minute",
        ),
        ("2026-12-01", "12Z-1764590400.hour"),
        ("2026-12-01", "day-1764633600.day"),
        ("open", "13-05Z-0123456789abcdef0123456789abcdef-7.open"),
    ];

    for case in 0..CASES * 10 {
        let mut built = || -> String {
            (0..random.below(24))
                .map(|_| PIECES[random.below(PIECES.len())])
                .collect()
        };
        let (directory, file) = (built(), built());
        survives(case, file.as_bytes(), |_| {
            let _parsed: Result<_, _> = crate::names::name_parse(&directory, &file);
        });
        let (directory, file) = valid[random.below(valid.len())];
        let mut changed: Vec<char> = file.chars().collect();
        let place = random.below(changed.len());
        changed[place] = PIECES[random.below(PIECES.len())].chars().next().unwrap();
        let changed: String = changed.into_iter().collect();
        survives(case, changed.as_bytes(), |_| {
            let _parsed: Result<_, _> = crate::names::name_parse(directory, &changed);
        });
    }
}

#[test]
fn the_temporary_name_parser_survives_any_names() {
    // Goal: a name in `open/`, however a hand or a damaged disk made it, is a seal's or a
    // build's temporary, which it names exactly, or is left alone, never a panic.
    // Method: parse names built from a temporary name's pieces and multibyte ones, and valid
    // temporary names with one character changed, from a fixed seed.
    const PIECES: [&str; 14] = [
        ".",
        "1",
        "0",
        "-",
        "Z-",
        ".minute",
        ".hour",
        ".day",
        ".tmp",
        "2026-12-01",
        "é",
        "ab",
        "∂",
        "-5",
    ];
    let mut random = Random(0x7E3B);
    let day = day_of_date("2026-12-01").unwrap();
    let valid = [
        minute_temp_name(day * 1_440 + 604, [0xAB; 16], 1, 5),
        period_temp_name(
            Period::Hour,
            PeriodName {
                start: day * 24 + 13,
                stamp: 5,
            },
        ),
        period_temp_name(
            Period::Day,
            PeriodName {
                start: day,
                stamp: 5,
            },
        ),
    ];

    for case in 0..CASES * 10 {
        let built: String = (0..random.below(16))
            .map(|_| PIECES[random.below(PIECES.len())])
            .collect();
        survives(case, built.as_bytes(), |_| {
            if let Ok(temporary) = temporary_parse(&built) {
                assert!(temporary.as_str() == built, "case {case} took {built:?}");
            }
        });
        let file = valid[random.below(valid.len())].as_str();
        let mut changed: Vec<char> = file.chars().collect();
        let place = random.below(changed.len());
        changed[place] = PIECES[random.below(PIECES.len())].chars().next().unwrap();
        let changed: String = changed.into_iter().collect();
        survives(case, changed.as_bytes(), |_| {
            if let Ok(temporary) = temporary_parse(&changed) {
                assert!(
                    temporary.as_str() == changed,
                    "case {case} took {changed:?}"
                );
            }
        });
    }
}

#[test]
fn the_facts_decoder_survives_any_bytes() {
    // Goal: a header's machine facts, however damaged, decode to facts within their bounds or
    // are refused, never a panic.
    // Method: decode random bytes, cuts and flipped bits of encoded facts, and encoded facts
    // with one varint replaced by an edge value, from a fixed seed.
    use crate::bounds::FACTS_BYTES_MAX;
    use crate::facts::{Facts, Level, facts_decode, facts_encode};
    let facts = Facts {
        model: Some(b"Mac17,8"),
        chip: Some(b"Apple M5 Pro"),
        architecture: Some(b"arm64"),
        cpu_cores: Some(18),
        gpu_cores: Some(20),
        memory_bytes: Some(48 << 30),
        levels: Some([
            Level {
                name: b"Super",
                logical_cpus: 6,
            },
            Level {
                name: b"Performance",
                logical_cpus: 12,
            },
        ]),
        boot_wall_ns: Some(1_764_000_000_123_456_789),
    };
    let mut valid = vec![0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut valid).unwrap();
    valid.truncate(length);
    let mut random = Random(0xFAC7);

    for case in 0..CASES * 10 {
        let bytes = match random.below(4) {
            0 => varint_mutated(&valid, &mut random).unwrap_or_else(|| valid.clone()),
            _ => damaged(&valid, &mut random),
        };
        survives(case, &bytes, |bytes| {
            if let Ok(decoded) = facts_decode(bytes) {
                let mut again = vec![0; FACTS_BYTES_MAX];
                assert!(
                    facts_encode(&decoded, &mut again).is_ok(),
                    "case {case} decoded facts its encoder refuses"
                );
            }
        });
    }
}

#[test]
fn the_clock_reader_reads_any_damaged_clock_file_as_a_lost_clock() {
    // Goal: a clock file changed in any way dates nothing from its bytes: the read gives the
    // lost clock at the newest known stamp, never a panic.
    // Method: write random bytes, cuts, flipped bits and edge bytes of a saved clock file, from
    // a fixed seed, and read each.
    use crate::directory::Directory;
    use crate::directory::tests::Scratch;
    use crate::retention::{Clock, ClockReading};
    let scratch = Scratch::new("clock-property");
    let root = Directory::open(&scratch.0).unwrap();
    let saved_at = ClockReading {
        boot: 7,
        continuous_ns: 100 * 1_000_000_000,
        wall_ns: 1_796_000_000 * 1_000_000_000,
    };
    Clock::started_at(&saved_at).write(&root).unwrap();
    let valid = std::fs::read(scratch.0.join("clock")).unwrap();
    let now = ClockReading {
        boot: 7,
        continuous_ns: 160 * 1_000_000_000,
        wall_ns: 1_795_000_000 * 1_000_000_000,
    };
    let newest_stamp = 1_795_500_000;
    let lost = Clock::lost(&now, newest_stamp);
    let mut random = Random(0xC10C);

    for case in 0..CASES {
        let mut bytes = damaged(&valid, &mut random);
        if random.below(2) == 0 {
            bytes = valid.clone();
            mutate(&mut bytes, &mut random);
        }
        std::fs::write(scratch.0.join("clock"), &bytes).unwrap();
        survives(case, &bytes, |bytes| {
            let read = Clock::read(&root, &now, newest_stamp).unwrap();
            if bytes != valid.as_slice() {
                assert_eq!(read, lost, "case {case} read a changed clock as a value");
            }
        });
    }
}

#[test]
fn the_period_reader_gives_a_period_in_range_or_refuses_any_text() {
    // Goal: a period file the app or a hand wrote gives a period from a minute to ten years, or
    // is refused, never a made-up period and never a panic.
    // Method: write texts built from digits, signs, spaces, line ends and multibyte characters,
    // from a fixed seed, and read each.
    use crate::directory::Directory;
    use crate::directory::tests::Scratch;
    use crate::retention::RetentionPeriod;
    const PIECES: [&str; 12] = [
        "0",
        "1",
        "6",
        "9",
        "86400",
        "\n",
        " ",
        "+",
        "-",
        "é",
        "99999999999",
        "\0",
    ];
    let scratch = Scratch::new("period-property");
    let root = Directory::open(&scratch.0).unwrap();
    let mut random = Random(0x9E71);

    for case in 0..CASES * 5 {
        let text: String = (0..random.below(8))
            .map(|_| PIECES[random.below(PIECES.len())])
            .collect();
        std::fs::write(scratch.0.join("period"), &text).unwrap();
        survives(case, text.as_bytes(), |_| {
            if let Ok(period) = RetentionPeriod::read(&root) {
                assert!(
                    (60..=10 * 366 * 86_400).contains(&period.seconds()),
                    "case {case} read {text:?} as {} s",
                    period.seconds()
                );
            }
        });
    }
}

#[test]
fn the_directory_entry_decoder_survives_any_bytes() {
    // Goal: a listing's buffer, however the kernel or a damaged disk filled it, decodes into an
    // entry within the buffer that moves the listing forward, or is refused, never a panic.
    // Method: decode random bytes and a valid `dirent64` with one byte changed, from a fixed
    // seed, and check each entry's length and name against the bytes.
    use crate::directory::entry_decode;
    let mut valid = vec![0_u8; 32];
    valid[16..18].copy_from_slice(&32_u16.to_ne_bytes());
    valid[18..20].copy_from_slice(&4_u16.to_ne_bytes());
    valid[21..25].copy_from_slice(b"open");
    let mut random = Random(0xD1E7);

    for case in 0..CASES * 10 {
        let mut bytes = damaged(&valid, &mut random);
        if random.below(2) == 0 {
            bytes = valid.clone();
            mutate(&mut bytes, &mut random);
        }
        survives(case, &bytes, |bytes| {
            if let Ok((length, name)) = entry_decode(bytes) {
                assert!(length > 21, "case {case} moves the listing by {length}");
                assert!(length <= bytes.len(), "case {case} ends past its buffer");
                if let Some(name) = name {
                    assert!(21 + name.len() < length, "case {case} names past its entry");
                }
            }
        });
    }
}
