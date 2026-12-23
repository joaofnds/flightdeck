use model::programs::Program;

use super::{HourBuilder, Part, Period, PeriodFile, PeriodName, Rank, ids};
use crate::ReadError;
use crate::level::Level;
use crate::minute::MinuteEncoder;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, USER_NS, Usage,
};
use crate::summary::{Name, Named, Reading};
use crate::test_files::{
    MinuteSecond, columns_of, columns_written, minute_sealed, period_with_header,
};
use crate::varint::{Cursor, Writer};

const HOUR: u64 = 483_000;

fn programs(entry: u32) -> Program<'static> {
    const NAMES: [&[u8]; 3] = [b"tool-0", b"tool-1", b"tool-2"];
    Program {
        executable_name: NAMES[usize::try_from(entry).unwrap()],
        app_path: None,
    }
}

/// The name of the hour the tests build, stamped 5.
const HOUR_NAME: PeriodName = PeriodName {
    start: HOUR,
    stamp: 5,
};

/// An hour of minutes 7 and 8, each of three tools, tool `n` spending `n + 1` ms of CPU a
/// second, and spiking at second 8:30.
fn hour_file() -> Vec<u8> {
    let minutes: Vec<Vec<u8>> = [7, 8].iter().map(|&minute| minute_file(minute)).collect();
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(&sources, HOUR_NAME, &mut bytes)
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
        facts: &crate::test_files::FACTS_NONE,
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
                    start_awake_ns: 0,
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
    let ranks = hour
        .ranks(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap()[2 * spans..3 * spans]
        .to_vec();
    let frames = hour
        .frames_index(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();
    hour.frames_load(bytes.as_slice(), frames, [2].into_iter())
        .unwrap();
    let detail = hour.details(bytes.as_slice(), frames, 2, &ranks).unwrap()[8];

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
fn refuses_hour_app_summaries_without_member_counts() {
    // Remove the CPU counts from the hour to check that its ranking and frames
    // cannot supply complete App summaries alone.
    let magic = Period::Hour.magic();
    let mut parts = columns_of(&hour_file(), magic);
    let counts = ids::owner(Level::Minute, false, 0, Part::Evidence);
    parts.0.retain(|column| column.id != counts);
    let bytes = columns_written(&parts, magic).unwrap();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let read = hour.owner_summaries_check(bytes.as_slice(), Level::Minute, (0, false));

    assert_eq!(read, Err(ReadError::Refused));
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
    let ten_seconds = Period::Hour
        .levels()
        .iter()
        .position(|&level| level == Level::TenSeconds)
        .unwrap();
    period_with_header(bytes, Period::Hour, |header| {
        header.totals[ten_seconds][7 * 6].seconds += 1;
    })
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
fn a_refused_reread_keeps_the_header_of_the_file_read_before() {
    // Goal: a reader that refuses another file's header keeps the header it last checked whole,
    // rather than one with the refused file's first fields over the totals of the file before.
    // Method: read an hour, then reread one whose start and a ten-second total differ, which
    // its nesting check refuses after its first fields decode.
    let valid = hour_file();
    let refused = period_with_header(&valid, Period::Hour, |header| {
        header.start += 1;
    });
    let refused = with_ten_second_total_raised(&refused);
    let mut file = PeriodFile::read(valid.as_slice(), Period::Hour).unwrap();
    let before = file.header().clone();

    let reread = file.reread(refused.as_slice());

    assert!(reread.is_err());
    assert_eq!(*file.header(), before);
}

#[test]
fn a_span_without_a_member_that_ranks_is_refused() {
    // Goal: a ranking that gives a value to a span its frame says no member was in is refused,
    // rather than drawn as an App with no member.
    // Method: give tool 0's CPU over minute 12, which no minute file holds, a sum and read the
    // hour's CPU.
    let changed = with_absent_span_ranked();
    let mut hour = PeriodFile::read(changed.as_slice(), Period::Hour).unwrap();

    let read = hour.owner_summaries(changed.as_slice(), Level::Minute, (0, false));

    assert_eq!(read.err(), Some(ReadError::Refused));
}

#[test]
fn a_page_refuses_an_app_whose_ranking_gives_a_value_to_a_span_without_a_member() {
    // Goal: a page that draws one App checks its ranking against its frame as a whole read
    // does, so it never draws a value where no member was (review SP6).
    // Method: give tool 0's CPU over minute 12, which no minute file holds, a sum, and read
    // tool 0 as a page does, from its ranking and its frame.
    let changed = with_absent_span_ranked();

    let read = minute_cpu_details(&changed, 0);

    assert_eq!(read.err(), Some(ReadError::Refused));
}

#[test]
#[should_panic(expected = "the frames index read last")]
fn details_through_the_index_of_another_measure_stop() {
    // Goal: a page never reads one measure's details through another's index, which would
    // pass every check and draw the wrong measure (review AR3).
    // Method: read CPU's index, then memory's, and ask for a row through CPU's.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let cpu = hour
        .frames_index(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();
    hour.frames_index(bytes.as_slice(), Level::Minute, (1, false))
        .unwrap();
    let spans = Period::Hour.spans(Level::Minute);

    hour.details(bytes.as_slice(), cpu, 0, &vec![Rank::default(); spans])
        .unwrap();
}

/// The details of row `row`'s CPU over the minutes of `bytes`, an hour file, read as a page
/// reads them, from its ranking and its frame.
fn minute_cpu_details(bytes: &[u8], row: usize) -> Result<Vec<super::Detail>, ReadError> {
    let mut hour = PeriodFile::read(bytes, Period::Hour).unwrap();
    let spans = Period::Hour.spans(Level::Minute);
    let ranks = hour.ranks(bytes, Level::Minute, (0, false)).unwrap()
        [row * spans..(row + 1) * spans]
        .to_vec();
    let frames = hour.frames_index(bytes, Level::Minute, (0, false)).unwrap();
    hour.details(bytes, frames, row, &ranks)
}

/// The hour file, with tool 0's CPU over minute 12, which no minute file holds, given a sum in
/// its ranking, every CRC made to match.
fn with_absent_span_ranked() -> Vec<u8> {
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
    columns_written(&(columns, fields), Period::Hour.magic()).unwrap()
}

#[test]
fn highests_whose_ticks_parts_and_elapsed_times_fall_read_back_as_sealed() {
    // Goal: a frames row keeps each highest exactly, though a later span's highest comes from
    // another run whose tick, elapsed time and part are lower than the span's before it.
    // Method: seal minute 7 from run 9's part 9, near the largest tick, and minute 8 from run 4's
    // part 0, from tick 4 and with shorter seconds, each with the tool spiking at second 30,
    // build the hour, and read the tool's highests over both minutes from its frame.
    let tool = |cpu_ms: i64| {
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = cpu_ms * 1_000_000;
        SecondProcess {
            identity: ProcessIdentity {
                pid: 10,
                unique_id: 1,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(values),
            attribution: Attribution::App,
        }
    };
    let minute = |(run, part, minute): ([u8; 16], u32, u64), first_tick: u64, elapsed_ns: u64| {
        let seconds: Vec<MinuteSecond> = (0..60)
            .map(|offset| MinuteSecond {
                offset,
                tick: first_tick + offset,
                elapsed_ns: Some(elapsed_ns),
                processes: vec![tool(if offset == 30 { 50 } else { 1 })],
            })
            .collect();
        minute_sealed((run, part, HOUR * 60 + minute), &seconds)
    };
    let minutes = [
        minute(([9; 16], 9, 7), u64::MAX - 1_000, 1_000_000_001),
        minute(([4; 16], 0, 8), 4, 900_000_000),
    ];
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(&sources, HOUR_NAME, &mut bytes)
        .unwrap();

    let details = minute_cpu_details(&bytes, 0).unwrap();

    let named = |value: i64, elapsed: u64, (offset, run, part, tick): (u32, u32, u32, u64)| {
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
    let highs = [details[7].high, details[8].high];
    assert_eq!(
        highs,
        [
            named(
                50_000_000,
                1_000_000_001,
                (7 * 60 + 30, 1, 9, u64::MAX - 1_000 + 30)
            ),
            named(50_000_000, 900_000_000, (8 * 60 + 30, 0, 0, 34)),
        ]
    );
}

#[test]
fn each_owner_column_id_names_its_level_measure_and_part() {
    // Goal: a tool that reads an hour or day file's directory names each App or group column by
    // the id the builder gave it, so a change to how ids are laid out cannot name one wrongly.
    // Method: make the id of every level, owner, measure and part, read each back, and read a
    // whole-Mac column's id, which names no owner.
    let mut made = Vec::new();
    for level in Level::ALL {
        for groups in [false, true] {
            for measure in 0..crate::summary::MEASURES.len() {
                for part in [Part::Rank, Part::Index, Part::Frames] {
                    made.push((
                        level,
                        ids::owner(level, groups, measure, part),
                        (groups, measure, part),
                    ));
                }
            }
        }
    }

    let read: Vec<_> = made
        .iter()
        .map(|&(level, id, _)| ids::owner_of(level, id))
        .collect();

    let expected: Vec<_> = made.iter().map(|&(_, _, owner)| Some(owner)).collect();
    assert_eq!(read, expected);
    assert_eq!(
        ids::owner_of(
            Level::Hour,
            ids::line(
                Level::Hour,
                (
                    crate::summary::LineForm::Sum,
                    crate::lines::LineCode::of(1).unwrap(),
                ),
                0,
            )
        ),
        None
    );
}

#[test]
fn the_oldest_input_tick_bounds_the_life_of_both_summaries() {
    // Goal: a reader can prove all inputs are still live without opening every minute.
    // Method: seal ticks 59 ns apart ending at second 3, then aggregate twice.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let mut day_bytes = Vec::new();
    let day_name = PeriodName {
        start: HOUR / 24,
        stamp: 5,
    };
    super::DayBuilder::day()
        .build(&[bytes.as_slice()], day_name, &mut day_bytes)
        .unwrap();
    let mut day = PeriodFile::read(day_bytes.as_slice(), Period::Day).unwrap();

    assert_eq!(hour.oldest_stamp(bytes.as_slice()).unwrap(), 2);
    assert_eq!(day.oldest_stamp(day_bytes.as_slice()).unwrap(), 2);
}

#[test]
fn an_hour_with_no_valid_lower_bound_cannot_prove_all_rows_are_kept() {
    // Goal: a reader never treats missing or inconsistent retention metadata as a fresh hour.
    // Method: write a bound above the newest tick and remove the column in another copy.
    let magic = Period::Hour.magic();
    let mut parts = columns_of(&hour_file(), magic);
    let stamp = parts
        .0
        .iter_mut()
        .find(|column| column.id == ids::OLDEST_STAMP)
        .unwrap();
    stamp.bytes = vec![6];
    let invalid = columns_written(&parts, magic).unwrap();
    parts.0.retain(|column| column.id != ids::OLDEST_STAMP);
    let missing = columns_written(&parts, magic).unwrap();

    let read = |bytes: &[u8]| {
        PeriodFile::read(bytes, Period::Hour)
            .unwrap()
            .oldest_stamp(bytes)
    };
    assert_eq!(read(&invalid), Err(ReadError::Refused));
    assert_eq!(read(&missing), Err(ReadError::Refused));
}
