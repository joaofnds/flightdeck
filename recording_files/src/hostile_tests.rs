//! The inputs the code review of 2026-12-01 built to crash the seal, the minute reader and the
//! builds, or to make one call allocate far past what a valid file needs, kept so each stays
//! refused (evidence/TASK-223/code-review-*.md on the board).
use model::programs::Program;

use crate::level::Level;
use crate::lines::{Line, LineCode};
use crate::minute::{MinuteEncoder, MinuteFile, SPANS, SpanTotals, ids};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::period::{DayBuilder, HourBuilder, Period, PeriodName};
use crate::second::{
    Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, SYSTEM_NS, Second, SecondProcess,
    Series, Tick, USER_NS, Usage,
};
use crate::summary::LineForm;
use crate::test_files::{columns_of, columns_written, minute_with_header, period_with_header};
use crate::varint::Writer;

/// Wall hour 483,000, the first hour of wall day 20,125.
const DAY: u64 = 20_125;
const HOUR: u64 = DAY * 24;
const FAN_RPM: u16 = 55;

fn programs(_entry: u32) -> Program<'static> {
    Program {
        executable_name: b"tool",
        app_path: None,
    }
}

fn process(unique_id: u64, values: [i64; PROCESS_READINGS]) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid: 10,
            unique_id,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: 0,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// The open file of run `run`'s wall minute `wall_minute`, a second at each offset of
/// `seconds`, each with its elapsed time and its processes, read back as a seal reads it.
fn open_file(
    (run, wall_minute): (u8, u64),
    seconds: &[(u64, Option<u64>, Vec<SecondProcess>)],
) -> DecodedFile {
    let header = OpenHeader {
        run: [run; 16],
        part: 0,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: &crate::test_files::FACTS_NONE,
    };
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header, &mut bytes).unwrap();
    let mut second = Second::new();
    for (offset, elapsed_ns, processes) in seconds {
        second.clear();
        second.tick = Tick {
            tick: 1_000 + offset,
            wall_ns: (wall_minute * 60 + offset) * 1_000_000_000,
            continuous_ns: *offset,
            awake_ns: *offset,
            elapsed_ns: *elapsed_ns,
            sources: 0,
        };
        second.machine.push(MachineValue {
            series: Series {
                reading: FAN_RPM,
                instance: 0,
            },
            value: 1_000_f64.to_bits().cast_signed(),
        });
        second.processes.extend(processes.iter().copied());
        writer.append(&second, programs, &mut bytes).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(bytes.as_slice(), &mut file);
    file
}

fn sealed(file: &DecodedFile) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    MinuteEncoder::new().encode(file, 7, &mut bytes)?;
    Ok(bytes)
}

/// A valid minute file of minute `minute` of `HOUR`, a second of a tool each second.
fn minute_file(run: u8, minute: u64) -> Vec<u8> {
    let seconds: Vec<_> = (0..60)
        .map(|offset| {
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = 1_000_000;
            (offset, Some(1_000_000_000), vec![process(1, values)])
        })
        .collect();
    sealed(&open_file((run, HOUR * 60 + minute), &seconds)).unwrap()
}

/// `valid` with its header's spans' totals changed by `change`, every CRC made to match.
fn minute_with_spans(valid: &[u8], change: impl FnOnce(&mut [SpanTotals; SPANS + 1])) -> Vec<u8> {
    minute_with_header(valid, |header| change(&mut header.spans))
}

#[test]
fn a_minute_header_whose_spans_overflow_their_sum_is_refused() {
    // Goal: a minute file whose span second counts overflow when added is refused, rather than
    // crashing its reader (review SP1, ST1, SE1).
    // Method: give a valid minute's first span u64::MAX seconds and its second the rest plus
    // one, so the sum wraps to the minute's count, CRCs made to match, and read it.
    let valid = minute_file(1, 4);
    let crafted = minute_with_spans(&valid, |spans| {
        spans[0].seconds = u64::MAX;
        spans[1].seconds = spans[SPANS].seconds + 1;
        for span in &mut spans[2..SPANS] {
            span.seconds = 0;
        }
    });

    let read = MinuteFile::read(crafted.as_slice());

    assert!(read.is_err());
}

#[test]
fn a_second_of_the_largest_elapsed_time_is_not_sealed() {
    // Goal: an open file whose second claims the largest elapsed time is refused by its seal,
    // rather than crashing it (review SE3, minute.rs elapsed plus one).
    // Method: seal an open file of one second whose elapsed time is u64::MAX.
    let file = open_file((1, HOUR * 60), &[(0, Some(u64::MAX), Vec::new())]);

    let sealed = sealed(&file);

    assert!(sealed.is_err());
}

#[test]
fn an_app_whose_processes_overflow_its_sum_is_not_sealed() {
    // Goal: an open file whose App's processes add past an i64 is refused by its seal, rather
    // than crashing it (review ST2, SE3, minute.rs member sum).
    // Method: seal one timed second of two processes of one App, each with i64::MAX of CPU.
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = i64::MAX;
    let processes = vec![process(1, values), process(2, values)];
    let file = open_file((1, HOUR * 60), &[(0, Some(1_000_000_000), processes)]);

    let sealed = sealed(&file);

    assert!(sealed.is_err());
}

#[test]
fn seconds_whose_elapsed_times_overflow_their_span_are_not_sealed() {
    // Goal: an open file whose seconds' elapsed times add past a u64 is refused by its seal
    // (review ST2, SE3, span totals).
    // Method: seal three seconds of one span, each of half the largest elapsed time plus one.
    let half = u64::MAX / 2 + 1;
    let seconds: Vec<_> = (0..3)
        .map(|offset| (offset, Some(half), Vec::new()))
        .collect();
    let file = open_file((1, HOUR * 60), &seconds);

    let sealed = sealed(&file);

    assert!(sealed.is_err());
}

#[test]
fn an_app_whose_seconds_overflow_its_summary_is_not_sealed() {
    // Goal: an App whose CPU over a span adds past an i64 is refused by the seal (review SE3,
    // summary.rs App summary sum).
    // Method: seal two timed seconds of one process whose user and system time add to
    // i64::MAX.
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = i64::MAX / 2;
    values[SYSTEM_NS] = i64::MAX / 2 + 1;
    let seconds: Vec<_> = (0..2)
        .map(|offset| (offset, Some(1_000_000_000), vec![process(1, values)]))
        .collect();
    let file = open_file((1, HOUR * 60), &seconds);

    let sealed = sealed(&file);

    assert!(sealed.is_err());
}

#[test]
fn an_hour_leaves_out_a_minute_whose_totals_would_overflow_it() {
    // Goal: a minute file whose header totals pass its own checks but would overflow an hour's
    // span is left out of the hour and counted, rather than crashing the build or failing it
    // (review ST3, SE2, AR8).
    // Method: give a valid minute's first span u64::MAX of elapsed time and its second one
    // nanosecond, which share the minute level's span, and build an hour of it and a valid
    // minute.
    let valid = minute_file(1, 5);
    let crafted = minute_with_spans(&minute_file(1, 4), |spans| {
        spans[0].elapsed_ns = u64::MAX;
        spans[1].elapsed_ns = 1;
    });
    let mut bytes = Vec::new();

    let left_out = HourBuilder::hour()
        .build(
            &[crafted.as_slice(), valid.as_slice()],
            PeriodName {
                start: HOUR,
                stamp: 9,
            },
            &mut bytes,
        )
        .unwrap();

    assert_eq!(left_out.inputs, 1);
}

/// A valid hour file of `HOUR + hour`, of minutes 0 and 1.
fn hour_file(hour: u64) -> Vec<u8> {
    let minutes: Vec<Vec<u8>> = (0..2)
        .map(|minute| {
            let seconds: Vec<_> = (0..60)
                .map(|offset| {
                    let mut values = [0; PROCESS_READINGS];
                    values[USER_NS] = 1_000_000;
                    (offset, Some(1_000_000_000), vec![process(1, values)])
                })
                .collect();
            sealed(&open_file((1, (HOUR + hour) * 60 + minute), &seconds)).unwrap()
        })
        .collect();
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    HourBuilder::hour()
        .build(
            &sources,
            PeriodName {
                start: HOUR + hour,
                stamp: 5,
            },
            &mut bytes,
        )
        .unwrap();
    bytes
}

#[test]
fn a_day_leaves_out_an_hour_whose_totals_would_overflow_it() {
    // Goal: an hour file whose totals pass its own checks but would overflow a day's span is
    // left out of the day and counted (review SE2).
    // Method: give a valid hour's minutes 0 and 1, and their first ten-second spans, u64::MAX
    // and one nanosecond of elapsed time, which share the day's coarsest span, and build a day
    // of it and a valid hour.
    let valid = hour_file(1);
    let minute = Period::Hour
        .levels()
        .iter()
        .position(|&level| level == Level::Minute)
        .unwrap();
    let ten = Period::Hour
        .levels()
        .iter()
        .position(|&level| level == Level::TenSeconds)
        .unwrap();
    let crafted = period_with_header(&hour_file(0), Period::Hour, |header| {
        header.totals[minute][0].elapsed_ns = u64::MAX;
        header.totals[minute][1].elapsed_ns = 1;
        for span in 0..12 {
            header.totals[ten][span].elapsed_ns = match span {
                0 => u64::MAX,
                6 => 1,
                _ => 0,
            };
        }
    });
    let mut bytes = Vec::new();

    let left_out = DayBuilder::day()
        .build(
            &[crafted.as_slice(), valid.as_slice()],
            PeriodName {
                start: DAY,
                stamp: 9,
            },
            &mut bytes,
        )
        .unwrap();

    assert_eq!(left_out.inputs, 1);
}

#[test]
fn a_line_with_more_instances_than_a_file_holds_is_refused() {
    // Goal: a summary column naming more instances of one whole-Mac line than a file may
    // hold is refused, rather than filling memory far past any valid file's (review SE4).
    // Method: repeat a valid minute's summary of fan 0 for 20,000 instances, past
    // LINE_INSTANCES_MAX, CRCs made to match, and read the line's summaries.
    let valid = minute_file(1, 4);
    let (mut columns, fields) = columns_of(&valid, crate::minute::MINUTE_MAGIC);
    let id = ids::line_summary(LineForm::Sum, Line::FanSpeed(0).code());
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    assert_eq!(column.bytes[0], 0, "instance 0 is one byte");
    let spans = column.bytes[1..].to_vec();
    let mut buffer = vec![0; 4];
    column.bytes.clear();
    for instance in 0..20_000_u64 {
        let mut writer = Writer::new(&mut buffer);
        writer.unsigned(instance).unwrap();
        let length = writer.length();
        column.bytes.extend_from_slice(&buffer[..length]);
        column.bytes.extend_from_slice(&spans);
    }
    column.count *= 20_000;
    let crafted = columns_written(&(columns, fields), crate::minute::MINUTE_MAGIC).unwrap();
    let mut file = MinuteFile::read(crafted.as_slice()).unwrap();

    let summaries = file.summaries(
        crafted.as_slice(),
        LineCode::of(Line::FanSpeed(0).code()).unwrap(),
    );

    assert!(summaries.is_err());
}
