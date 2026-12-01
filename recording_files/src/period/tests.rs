use model::programs::Program;

use super::{HourBuilder, Part, Period, PeriodFile, Rank, ids};
use crate::Refusal;
use crate::level::Level;
use crate::minute::MinuteEncoder;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, USER_NS, Usage,
};
use crate::test_files::{columns_of, columns_written};
use crate::varint::{Cursor, Writer};

const HOUR: u64 = 483_000;

fn programs(entry: u32) -> Program<'static> {
    const NAMES: [&[u8]; 3] = [b"tool-0", b"tool-1", b"tool-2"];
    Program {
        executable_name: NAMES[usize::try_from(entry).unwrap()],
        app_path: None,
    }
}

/// An hour of minutes 7 and 8, each of three tools, tool `n` spending `n + 1` ms of CPU a
/// second, and spiking at second 8:30.
fn hour_file() -> Vec<u8> {
    let minutes: Vec<Vec<u8>> = [7, 8].iter().map(|&minute| minute_file(minute)).collect();
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(&sources, (HOUR, 5), &mut bytes)
        .unwrap();
    bytes
}

fn minute_file(minute: u64) -> Vec<u8> {
    let wall_minute = HOUR * 60 + minute;
    let header = OpenHeader {
        run: [4; 16],
        part: 0,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: b"",
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open).unwrap();
    let mut second = Second::new();
    for offset in 0..60 {
        second.clear();
        second.tick = Tick {
            tick: minute * 60 + offset,
            wall_ns: (wall_minute * 60 + offset) * 1_000_000_000,
            continuous_ns: offset,
            awake_ns: offset,
            elapsed_ns: Some(1_000_000_000),
            sources: 0,
        };
        for program in 0..3 {
            let spike = if minute == 8 && offset == 30 { 40 } else { 0 };
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = (i64::from(program) + 1 + spike) * 1_000_000;
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 10,
                    unique_id: u64::from(program),
                    pid_version: 0,
                },
                program,
                usage: Usage::read(values),
                attribution: Attribution::App,
            });
        }
        writer.append(&second, programs, &mut open).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, 3, &mut sealed).unwrap();
    sealed
}

#[test]
fn a_page_draws_an_app_from_its_ranking_and_its_frame_alone() {
    // Goal: a page that draws one App reads that App's line from the ranking and its highest
    // from its own frame, and gets the summaries a whole read gives.
    // Method: read tool 2's CPU over minute 8 both ways.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let whole = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();
    let spans = Period::Hour.spans(Level::Minute);

    let rank = hour
        .ranks(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap()[2 * spans + 8];
    hour.frames_index(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();
    hour.frames_load(bytes.as_slice(), [2].into_iter()).unwrap();
    let detail = hour.details(bytes.as_slice(), Level::Minute, 2).unwrap()[8];

    let summary = whole[2][8].unwrap();
    assert_eq!(
        rank,
        Rank {
            sum: summary.sum,
            withheld: summary.withheld
        }
    );
    assert!(detail.present);
    assert_eq!(detail.high, summary.high);
    assert_eq!(summary.sum, (3 * 60 + 40) * 1_000_000);
    assert_eq!(summary.high.unwrap().name.offset, 8 * 60 + 30);
}

#[test]
fn an_app_s_spans_without_a_member_read_as_none() {
    // Goal: an App with no process in a span draws no point there, rather than a zero.
    // Method: read tool 0 over minute 6, which no minute file holds.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let whole = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();

    assert!(whole[0][6].is_none());
    assert!(whole[0][7].is_some());
}

/// `bytes`, an hour file, with its header's totals of ten-second span 7 × 6 one second
/// higher, every CRC made to match.
fn with_ten_second_total_raised(bytes: &[u8]) -> Vec<u8> {
    let (columns, fields) = columns_of(bytes, Period::Hour.magic());
    let mut cursor = Cursor::new(&fields);
    let mut values: Vec<u64> = Vec::new();
    while !cursor.is_empty() {
        values.push(cursor.unsigned().unwrap());
    }
    let ten_seconds = 9 + 2 * Period::Hour.spans(Level::Minute);
    values[ten_seconds + 2 * (7 * 6)] += 1;
    let mut raised = vec![0_u8; fields.len() + 16];
    let mut writer = Writer::new(&mut raised);
    for &value in &values {
        writer.unsigned(value).unwrap();
    }
    let length = writer.length();
    raised.truncate(length);
    columns_written(&(columns, raised), Period::Hour.magic()).unwrap()
}

#[test]
fn a_header_whose_ten_second_totals_differ_from_its_minutes_is_refused() {
    // Goal: an hour whose ten-second spans do not add up to its minutes is refused, since a
    // reader takes either level's denominators.
    // Method: raise one ten-second span's second count and read the hour.
    let bytes = with_ten_second_total_raised(&hour_file());

    let read = PeriodFile::read(bytes.as_slice(), Period::Hour);

    assert!(read.is_err());
}

#[test]
fn a_span_without_a_member_that_ranks_is_refused() {
    // Goal: a ranking that gives a value to a span its frame says no member was in is refused,
    // rather than drawn as an App with no member.
    // Method: give tool 0's CPU over minute 6 a sum and read the hour's CPU.
    let bytes = hour_file();
    let (mut columns, fields) = columns_of(&bytes, Period::Hour.magic());
    let rank = ids::owner(Level::Minute, false, 0, Part::Rank);
    let column = columns.iter_mut().find(|column| column.id == rank).unwrap();
    let mut cursor = Cursor::new(&column.bytes);
    let mut values: Vec<u64> = (0..column.count)
        .map(|_| cursor.unsigned().unwrap())
        .collect();
    values[2 * 6] = 2;
    let mut raw = vec![0_u8; column.bytes.len() + 16];
    let mut writer = Writer::new(&mut raw);
    for &value in &values {
        writer.unsigned(value).unwrap();
    }
    let length = writer.length();
    raw.truncate(length);
    column.bytes = raw;
    let changed = columns_written(&(columns, fields), Period::Hour.magic()).unwrap();
    let mut hour = PeriodFile::read(changed.as_slice(), Period::Hour).unwrap();

    let read = hour.owner_summaries(changed.as_slice(), Level::Minute, (0, false));

    assert_eq!(read.err(), Some(Refusal));
}

#[test]
fn a_row_whose_highests_move_back_reads_back_as_written() {
    // Goal: a frames row keeps each highest exactly, though a later span's highest comes from
    // another run whose tick, elapsed time or part is lower than the span's before it.
    // Method: write a row of four spans, one without a member and one without a highest, whose
    // highests' ticks, elapsed times and parts fall and rise, and decode it.
    use super::{Detail, detail_row_decode, details_encode};
    use crate::summary::{Name, Named, Reading};
    let high = |value: i64, elapsed: u64, (offset, run, part, tick): (u32, u32, u32, u64)| {
        Some(Named {
            reading: Reading { value, elapsed },
            name: Name {
                offset,
                run,
                part,
                tick,
            },
        })
    };
    let written = [
        Detail {
            present: true,
            partial: 2,
            high: high(-5, 1_000_000_001, (12, 1, 9, u64::MAX - 3)),
        },
        Detail::default(),
        Detail {
            present: true,
            partial: 0,
            high: None,
        },
        Detail {
            present: true,
            partial: 7,
            high: high(i64::MIN, 1, (3_599, 0, 0, 4)),
        },
    ];
    let mut raw = vec![0_u8; 4_096];
    let mut writer = Writer::new(&mut raw);
    let count = details_encode(&written, &mut writer).unwrap();
    let length = writer.length();

    let mut read = Vec::new();
    let mut details = Vec::new();
    let shape = (Period::Hour, written.len(), 2);
    detail_row_decode(
        &raw[..length],
        (count, shape),
        &mut details,
        &mut |_, detail| {
            read.push(*detail);
        },
    )
    .unwrap();

    assert_eq!(read, written);
}
