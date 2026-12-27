use model::programs::Program;

use super::{DayBuilder, HourBuilder, Period, PeriodFile, PeriodName, ids};
use crate::ReadError;
use crate::level::Level;
use crate::minute::MinuteEncoder;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, USER_NS, Usage,
};
use crate::summary::{AppSummary, MEASURES, MEASURES_LATER, Name, Named, Reading};
use crate::test_files::{
    MinuteSecond, columns_of, columns_written, minute_sealed, period_with_header,
};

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
fn a_page_draws_one_app_from_its_row_alone() {
    // Goal: a page that draws one App gets what a read of every App gives of it.
    // Method: read tool 2's CPU over the hour's minutes both ways.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let whole = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();

    let mut alone = vec![None; Period::Hour.spans(Level::Minute)];
    let source = bytes.as_slice();
    hour.owner_summaries_rows(
        source,
        Level::Minute,
        (0, false),
        2..3,
        |owner, span, read| {
            assert_eq!(owner, 2);
            alone[span] = Some(*read);
        },
    )
    .unwrap();

    assert_eq!(alone, whole[2]);
    let summary = alone[8].unwrap();
    assert_eq!(summary.sum, (3 * 60 + 40) * 1_000_000);
    assert_eq!(summary.high.unwrap().name.offset, 8 * 60 + 30);
}

#[test]
fn an_app_of_one_process_group_has_no_rows_of_its_own() {
    // Goal: an hour keeps what an App of one group read once, since the two are the same.
    // Method: build three tools, each an App of one group, and look for a column of the Apps.
    let bytes = hour_file();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let source = bytes.as_slice();
    let mut read = |groups| hour.owner_summaries(source, Level::TenSeconds, (0, groups));

    assert_eq!(read(false).unwrap(), read(true).unwrap());
    for &level in Period::Hour.levels() {
        let mut entries = hour.columns().entries().iter();
        assert!(!entries.any(|entry| matches!(ids::owner_of(level, entry.id), Some((false, ..)))));
    }
}

#[test]
fn refuses_hour_app_summaries_without_their_rows() {
    // Goal: an App whose rows a damaged hour lost reads as a refusal, never as an idle App.
    // Method: remove the column of the groups' CPU, which holds the Apps' too, and read each.
    let magic = Period::Hour.magic();
    let mut parts = columns_of(&hour_file(), magic);
    let rows = ids::owner(Level::Minute, true, 0, 0);
    parts.0.retain(|column| column.id != rows);
    let bytes = columns_written(&parts, magic).unwrap();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    for groups in [false, true] {
        let read = hour.owner_summaries(bytes.as_slice(), Level::Minute, (0, groups));

        assert_eq!(read, Err(ReadError::Refused));
    }
}

/// `hour`, built now, without the measures Flightdeck 0.8.19 did not keep.
fn hour_built_before(hour: &[u8]) -> Vec<u8> {
    let magic = Period::Hour.magic();
    let mut columns = columns_of(hour, magic);
    columns.0.retain(|column| {
        let mut levels = Period::Hour.levels().iter();
        !levels.any(|&level| {
            ids::owner_of(level, column.id).is_some_and(|(_, measure, _)| measure >= MEASURES_LATER)
        })
    });
    columns_written(&columns, magic).unwrap()
}

/// Checks that each span of `read` that an App ran in, which `cpu` says, has as many members as it
/// had and a reading of none of them.
fn assert_unread(read: &[Vec<Option<AppSummary>>], cpu: &[Vec<Option<AppSummary>>]) {
    assert_eq!(read.len(), cpu.len());
    let spans = |apps: &[Vec<Option<AppSummary>>]| apps.concat();
    let mut ran = 0;
    for (read, cpu) in spans(read).into_iter().zip(spans(cpu)) {
        assert_eq!(read.is_some(), cpu.is_some());
        let (Some(read), Some(cpu)) = (read, cpu) else {
            continue;
        };
        ran += 1;
        assert_eq!((read.sum, read.high, read.evidence.measured), (0, None, 0));
        assert_eq!(read.evidence.missing, cpu.evidence.measured);
        assert!(read.withheld > 0);
        read.check_evidence().unwrap();
    }
    assert!(ran > 0);
}

#[test]
fn an_hour_of_an_older_version_says_nobody_read_the_time_on_the_fastest_cores() {
    // Goal: a week that reaches back past an update draws a gap there, never an idle super core,
    // and the day file built from those hours keeps it.
    // Method: take the later measures out of an hour, read them at both levels, build the hour's
    // day and read them there.
    let bytes = hour_built_before(&hour_file());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let mut day = Vec::new();
    let name = PeriodName {
        start: HOUR / 24,
        stamp: 6,
    };
    let left_out = DayBuilder::day()
        .build(&[bytes.as_slice()], name, &mut day)
        .unwrap();
    let mut read_day = PeriodFile::read(day.as_slice(), Period::Day).unwrap();

    assert_eq!(left_out, super::LeftOut::default());
    for measure in MEASURES_LATER..MEASURES.len() {
        for &level in Period::Hour.levels() {
            let mut read = |measure| {
                let read = hour.owner_summaries(bytes.as_slice(), level, (measure, false));
                read.unwrap()
            };
            assert_unread(&read(measure), &read(0));
        }
        let mut read = |measure| {
            let read = read_day.owner_summaries(day.as_slice(), Level::Hour, (measure, false));
            read.unwrap()
        };
        assert_unread(&read(measure), &read(0));
    }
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

/// The process of a tool that spent `cpu_ms` ms of CPU.
fn tool(cpu_ms: i64) -> SecondProcess {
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
}

#[test]
fn highests_whose_ticks_parts_and_elapsed_times_fall_read_back_as_sealed() {
    // Goal: an hour keeps each highest and its name, and its second's length to a quarter of a
    // millisecond, though a later span's highest comes from another run whose tick, elapsed time
    // and part are lower than the span's before it.
    // Method: seal minute 7 from run 9's part 9, near the largest tick, and minute 8 from run 4's
    // part 0, from tick 4 and with shorter seconds, each with the tool spiking at second 30,
    // build the hour, and read the tool's highests over both minutes.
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
        minute(([9; 16], 9, 7), u64::MAX - 1_000, 1_000_300_000),
        minute(([4; 16], 0, 8), 4, 900_000_000),
    ];
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(&sources, HOUR_NAME, &mut bytes)
        .unwrap();

    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let read = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();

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
    let highs = [7, 8].map(|minute| read[0][minute].unwrap().high);
    assert_eq!(
        highs,
        [
            named(
                50_000_000,
                1_000_250_000,
                (7 * 60 + 30, 1, 9, u64::MAX - 1_000 + 30)
            ),
            named(50_000_000, 900_000_000, (8 * 60 + 30, 0, 0, 34)),
        ]
    );
}

#[test]
fn each_owner_column_id_names_its_level_measure_and_chunk() {
    // Goal: a tool that reads an hour or day file's directory names each App or group column by
    // the id the builder gave it, so a change to how ids are laid out cannot name one wrongly.
    // Method: make the id of every level, owner and measure and of two chunks, read each back, and
    // read a whole-Mac column's id, which names no owner.
    let mut made = Vec::new();
    for level in Level::ALL {
        for groups in [false, true] {
            for measure in 0..MEASURES.len() {
                for chunk in [0, 7] {
                    made.push((
                        level,
                        ids::owner(level, groups, measure, chunk),
                        (groups, measure, chunk),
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
            ids::line(Level::Hour, crate::lines::LineCode::of(1).unwrap(), 0)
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
    DayBuilder::day()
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
