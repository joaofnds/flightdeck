//! The decoders' property test (docs/recording-format.md, Every read checks its bytes and
//! bounds): every decoder takes random bytes, every cut of a valid file, flipped bits, and valid
//! files whose counts, lengths, offsets, indices and values were changed with their CRCs made to
//! match, and gives back an error or a valid value, never a panic, and never allocates past the
//! format's bounds. The seed is fixed, so a failure names a case that fails again.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;

use model::programs::Program;

use crate::allocator_count::largest_allocation_in;
use crate::bounds::{PREFIX_BYTES, RECORD_FIELDS_BYTES, RECORD_HEAD_BYTES};
use crate::column::{ColumnFile, ColumnFileWriter};
use crate::compression::{Compressor, Decompressor};
use crate::crc::crc32c;
use crate::hour::{HourFile, Resolution, hour_build};
use crate::minute::{MINUTE_MAGIC, MinuteEncoder, MinuteFile};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Absence, Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, RESIDENT_BYTES, Second,
    SecondCoalition, SecondEvent, SecondProcess, Series, Tick, USER_NS, Usage,
};
use crate::summary::MEASURES;

/// The largest single allocation a decoder may make: the room of its decoded file's largest
/// list, which the bounds size.
const ALLOCATION_MAX: usize = 64 * 1024 * 1024;
const CASES: u64 = 400;

/// splitmix64, so the cases follow from the seed alone.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(bound.max(1)).unwrap()).unwrap()
    }
}

static NAMES: LazyLock<Vec<String>> =
    LazyLock::new(|| (0..16).map(|entry| format!("tool-{entry}")).collect());

fn programs(entry: u32) -> Program<'static> {
    Program {
        executable_name: NAMES[usize::try_from(entry % 16).unwrap()].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Tool.app".as_slice()),
    }
}

const MINUTE: u64 = 29_000_000;

/// A valid open file of twenty seconds of six processes, with every kind of item.
fn open_file() -> Vec<u8> {
    let header = OpenHeader {
        run: [3; 16],
        part: 1,
        wall_minute: MINUTE,
        boot: 2,
        retention_offset_ns: 0,
        facts: b"facts",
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
        second.machine.push(MachineValue {
            series: Series {
                reading: 30,
                instance: 1,
            },
            value: i64::try_from(offset).unwrap(),
        });
        for unique_id in 0..6 {
            let mut values = [7; PROCESS_READINGS];
            values[USER_NS] = i64::try_from(offset * unique_id).unwrap();
            values[RESIDENT_BYTES] = i64::try_from(unique_id << 20).unwrap();
            let mut usage = Usage::read(values);
            if unique_id == 4 {
                usage.withhold(USER_NS, Absence::WentBack);
            }
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 1,
                    unique_id,
                    pid_version: 0,
                },
                program: u32::try_from(unique_id).unwrap(),
                usage,
                attribution: if unique_id == 5 {
                    Attribution::WithheldAcrossExec
                } else {
                    Attribution::App
                },
            });
        }
        second.coalitions.push(SecondCoalition {
            coalition: 9,
            usage: Usage::read([1; 9]),
        });
        second.events.push(SecondEvent {
            number: offset,
            kind: 1,
            identity: second.processes[0].identity,
            program: 0,
            coalition: 9,
            noticed: 0,
        });
        writer.append(&second, programs, &mut bytes).unwrap();
    }
    bytes
}

fn minute_file() -> Vec<u8> {
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open_file().as_slice(), &mut file);
    let mut bytes = Vec::new();
    MinuteEncoder::new().encode(&file, 5, &mut bytes).unwrap();
    bytes
}

fn hour_file() -> Vec<u8> {
    let minute = minute_file();
    let mut bytes = Vec::new();
    hour_build(&[minute.as_slice()], MINUTE / 60, 5, &mut bytes).unwrap();
    bytes
}

/// Random bytes, a cut of `valid`, or `valid` with a bit flipped.
fn damaged(valid: &[u8], random: &mut Random) -> Vec<u8> {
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

/// The columns of a minute or hour file, each its id, form, value count and decompressed bytes,
/// and its header's fields.
type Columns = (Vec<(u64, u8, u32, Vec<u8>)>, Vec<u8>);

fn columns_of(valid: &[u8], magic: [u8; 8]) -> Columns {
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
fn columns_written((columns, fields): &Columns, magic: [u8; 8]) -> Option<Vec<u8>> {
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

/// `valid`, a minute or hour file, written again with one column's decompressed bytes, its value
/// count or one byte of the header's fields changed, every CRC made to match.
fn column_file_mutated(valid: &[u8], magic: [u8; 8], random: &mut Random) -> Vec<u8> {
    let (mut columns, mut fields) = columns_of(valid, magic);
    let chosen = random.below(columns.len());
    match random.below(3) {
        0 => mutate(&mut columns[chosen].3, random),
        1 => {
            let count = &mut columns[chosen].2;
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
/// field's edge, or its value count one off, for a sweep that reaches every column's decoder.
fn column_files_swept(valid: &[u8], magic: [u8; 8]) -> Vec<Vec<u8>> {
    let columns = columns_of(valid, magic);
    let mut files = Vec::new();
    for column in 0..columns.0.len() {
        for place in 0..columns.0[column].3.len().min(12) {
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let mut changed = columns.clone();
                changed.0[column].3[place] = value;
                files.extend(columns_written(&changed, magic));
            }
        }
        for count in [1, -1] {
            let mut changed = columns.clone();
            changed.0[column].2 = changed.0[column].2.wrapping_add_signed(count);
            files.extend(columns_written(&changed, magic));
        }
    }
    files
}

/// Runs `decode` on `bytes` and fails the test where it panics or allocates past the bound.
fn survives(case: u64, bytes: &[u8], decode: impl FnOnce(&[u8])) {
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
    for program in file.processes.iter().filter_map(|process| process.program) {
        assert!(in_table(program, file.programs.len()));
    }
    for row in &file.process_rows {
        assert!(in_table(row.process, file.processes.len()));
    }
    for row in &file.coalition_rows {
        assert!(in_table(row.coalition, file.coalitions.len()));
    }
    for event in &file.events {
        assert!(in_table(event.process, file.processes.len()));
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
            assert!(range.start == *end && range.start <= range.end);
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
    let mut file = DecodedFile::new();
    if minute.decode_whole(bytes, &mut file).is_ok() {
        decoded_valid(&file);
    }
    if let Ok(summaries) = minute.machine_summaries(bytes, 30) {
        assert!(summaries.len() <= crate::bounds::MACHINE_SERIES_MAX);
    }
    let apps = minute.apps(bytes).map_or(0, |apps| apps.len());
    let groups = minute.groups(bytes, apps).map_or(0, |groups| groups.len());
    for measure in 0..MEASURES.len() {
        for (owners, by_group) in [(apps, false), (groups, true)] {
            if let Ok(summaries) = minute.app_summaries(bytes, measure, by_group, owners) {
                assert_eq!(summaries.len(), owners);
            }
        }
    }
}

/// Checks that a kept reading's name falls in the hour and in its run table.
fn name_in_hour(name: crate::summary::Name, runs: usize) {
    assert!(name.offset < 3_600);
    assert!(usize::try_from(name.run).unwrap() < runs);
}

fn hour_readers(bytes: &[u8]) {
    let Ok(mut hour) = HourFile::read(bytes) else {
        return;
    };
    let runs = hour.runs(bytes).map_or(0, |runs| runs.len());
    for resolution in [Resolution::Minute, Resolution::TenSeconds] {
        if let Ok(summaries) = hour.machine_summaries(bytes, resolution, 30, runs) {
            for (_, spans) in &summaries {
                assert_eq!(spans.len(), resolution.spans());
                for summary in spans {
                    for named in [summary.first, summary.high].into_iter().flatten() {
                        name_in_hour(named.name, runs);
                    }
                }
            }
        }
        let apps = hour.apps(bytes, resolution).map_or(0, |apps| apps.len());
        for measure in 0..MEASURES.len() {
            let measure = (measure, false);
            if let Ok(owners) = hour.owner_summaries(bytes, resolution, measure, apps, runs) {
                assert_eq!(owners.len(), apps);
                for summary in owners.iter().flatten().flatten() {
                    if let Some(high) = summary.high {
                        name_in_hour(high.name, runs);
                    }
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

    for case in 0..CASES {
        let bytes = if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            column_file_mutated(&valid, MINUTE_MAGIC, &mut random)
        };

        survives(case, &bytes, minute_readers);
    }
}

#[test]
fn the_minute_file_readers_survive_every_column_s_edge_values() {
    // Goal: every column's decoder, not only those a random case happens to reach, refuses or
    // reads values at a field's edge.
    // Method: sweep the first bytes of every column through edge values, and every value count
    // one off, and read each file through every reader.
    let files = column_files_swept(&minute_file(), MINUTE_MAGIC);

    for (case, bytes) in files.iter().enumerate() {
        survives(u64::try_from(case).unwrap(), bytes, minute_readers);
    }
}

#[test]
fn the_hour_file_readers_survive_any_bytes() {
    // Goal: an hour file, however crafted, gives a gap or its summaries, never a panic.
    // Method: read random, cut, flipped and rewritten mutated files through every reader, then
    // the sweep of every column's edge values.
    let valid = hour_file();
    let mut random = Random(0x40C5);

    for case in 0..CASES {
        let bytes = if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            column_file_mutated(&valid, crate::hour::HOUR_MAGIC, &mut random)
        };

        survives(case, &bytes, hour_readers);
    }
    for (case, bytes) in column_files_swept(&valid, crate::hour::HOUR_MAGIC)
        .iter()
        .enumerate()
    {
        survives(u64::try_from(case).unwrap(), bytes, hour_readers);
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
    assert!(valid.len() > PREFIX_BYTES);
}
