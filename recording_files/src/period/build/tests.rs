use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use model::programs::Program;

use super::{DayBuilder, HourBuilder};
use crate::allocator_count::allocator_calls_in;
use crate::apps::KeyKind;
use crate::bounds::OWNERS_MAX;
use crate::level::Level;
use crate::lines::{Line, SecondReadings, line_each, line_value};
use crate::machine::code;
use crate::minute::MinuteEncoder;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::period::{LeftOut, OWNERS_TOP, Part, Period, PeriodFile, PeriodName, ids};
use crate::property_tests::Random;
use crate::second::{
    Absence, Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, RESIDENT_BYTES, Second,
    SecondProcess, Series, Tick, USER_NS, Usage,
};
use crate::summary::{Name, Named, Reading, SeriesSummary, Summarized};
use crate::test_files::{
    CountingSource, FACTS_NONE, FACTS_TWO_LEVELS, columns_of, columns_written, span_summary,
};

/// Wall hour 483,000, the first hour of wall day 20,125.
const DAY: u64 = 20_125;
const HOUR: u64 = DAY * 24;
const CPU_USER: Series = Series {
    reading: 30,
    instance: 0,
};

static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..40_000)
        .map(|entry| format!("tool-{entry:05}"))
        .collect()
});
static BUNDLES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..4_200)
        .map(|bundle| format!("/Applications/App-{bundle:04}.app"))
        .collect()
});
/// The first program entry of the bundles' executables: entry `BUNDLED + 2 n` is executable
/// `a` of bundle `n`, and the next its executable `b`.
const BUNDLED: u32 = 50_000;
/// The first program entry of the bundles of long paths: entry `LONG_BUNDLED + n` is executable
/// `a` of long bundle `n`.
const LONG_BUNDLED: u32 = 60_000;
/// Bundles whose paths take about 4 KB, so 1,200 of them pass the union's 4 MiB of names.
static LONG_BUNDLES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..1_200)
        .map(|bundle| format!("/Applications/{}-{bundle:04}.app", "x".repeat(4_000)))
        .collect()
});

fn programs(entry: u32) -> Program<'static> {
    if entry >= LONG_BUNDLED {
        let bundle = usize::try_from(entry - LONG_BUNDLED).unwrap();
        return Program {
            executable_name: b"a",
            app_path: Some(LONG_BUNDLES[bundle].as_bytes()),
        };
    }
    if entry >= BUNDLED {
        let bundled = usize::try_from(entry - BUNDLED).unwrap();
        let executable: &[u8] = if bundled % 2 == 0 { b"a" } else { b"b" };
        return Program {
            executable_name: executable,
            app_path: Some(BUNDLES[bundled / 2].as_bytes()),
        };
    }
    Program {
        executable_name: NAMES[usize::try_from(entry).unwrap()].as_bytes(),
        app_path: None,
    }
}

/// One process of program `program`, spending `cpu_ms` ms of CPU with `resident_mb` MB
/// resident.
fn tool(program: u32, cpu_ms: i64, resident_mb: i64) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = cpu_ms * 1_000_000;
    values[RESIDENT_BYTES] = resident_mb << 20;
    SecondProcess {
        identity: ProcessIdentity {
            pid: 10,
            unique_id: u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// The minute file of run `run`'s seconds `seconds` of wall minute `wall_minute`, each second's
/// processes made by `processes` from its offset.
fn minute_file_of(
    (run, wall_minute): (u8, u64),
    seconds: impl IntoIterator<Item = u64>,
    processes: impl Fn(u64) -> Vec<SecondProcess>,
) -> Vec<u8> {
    minute_file_reading(
        (run, 0, wall_minute, &FACTS_NONE),
        seconds,
        processes,
        |_, _| {},
    )
}

/// The minute file `minute_file_of` makes, of part `part` of the run under facts `facts`, each
/// second then changed by `second_change` from its offset, which adds whole-Mac readings and
/// labels or sets the second's tick.
fn minute_file_reading(
    (run, part, wall_minute, facts): (u8, u32, u64, &[u8]),
    seconds: impl IntoIterator<Item = u64>,
    processes: impl Fn(u64) -> Vec<SecondProcess>,
    second_change: impl Fn(u64, &mut Second),
) -> Vec<u8> {
    let header = OpenHeader {
        run: [run; 16],
        part,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts,
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open).unwrap();
    let mut second = Second::new();
    for offset in seconds {
        second.clear();
        second.tick = Tick {
            tick: 1_000 + offset,
            wall_ns: (wall_minute * 60 + offset) * 1_000_000_000,
            continuous_ns: offset,
            awake_ns: offset,
            elapsed_ns: Some(1_000_000_000),
            sources: 0,
        };
        let spike = if offset == 45 { 50 } else { 0 };
        second.machine.push(MachineValue {
            series: CPU_USER,
            value: 10 + spike,
        });
        second_change(offset, &mut second);
        second.processes.extend(processes(offset));
        writer.append(&second, programs, &mut open).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, 7, &mut sealed).unwrap();
    sealed
}

/// The minute file of run `run`'s seconds of minute `minute` of hour `hour`, with `tools` tools
/// of a millisecond of CPU each, tool 0 spending `spike` ms more at second 45.
fn minute_file(
    (run, hour, minute): (u8, u64, u64),
    seconds: std::ops::Range<u64>,
    tools: u32,
    spike: i64,
) -> Vec<u8> {
    minute_file_of((run, hour * 60 + minute), seconds, |offset| {
        (0..tools)
            .map(|program| {
                let extra = if offset == 45 && program == 0 {
                    spike
                } else {
                    0
                };
                tool(program, 1 + extra, 1)
            })
            .collect()
    })
}

/// Run 1 reads minute 4 of `hour` from 0 to 29 s with two tools, run 2 reads it from 30 to
/// 59 s with tool 0 alone, spiking at second 45, and run 1 reads minute 5 whole.
fn minutes(hour: u64) -> Vec<Vec<u8>> {
    vec![
        minute_file((1, hour, 4), 0..30, 2, 0),
        minute_file((2, hour, 4), 30..60, 1, 50),
        minute_file((1, hour, 5), 0..60, 2, 0),
    ]
}

/// Three minutes of hour `hour`, each second reading in place of CPU 0 every reading a line reads,
/// the full second of `lines::tests`, under facts of its two levels, so the hour holds every line
/// a chart draws.
fn minutes_of_every_line(hour: u64) -> Vec<Vec<u8>> {
    let every_line = |_, second: &mut Second| {
        let (machine, labels) = crate::lines::tests::full_second();
        second.machine.clear();
        second.machine.extend(machine);
        second.labels.extend(labels);
    };
    let tools = |count: u32| move |_| (0..count).map(|program| tool(program, 1, 1)).collect();
    vec![
        minute_file_reading(
            (1, 0, hour * 60 + 4, &FACTS_TWO_LEVELS),
            0..30,
            tools(2),
            every_line,
        ),
        minute_file_reading(
            (2, 0, hour * 60 + 4, &FACTS_TWO_LEVELS),
            30..60,
            tools(1),
            every_line,
        ),
        minute_file_reading(
            (1, 1, hour * 60 + 5, &FACTS_TWO_LEVELS),
            0..60,
            tools(2),
            every_line,
        ),
    ]
}

fn hour_built(hour: u64, minutes: &[Vec<u8>]) -> (Vec<u8>, LeftOut) {
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    let left_out = HourBuilder::hour()
        .build(
            &sources,
            PeriodName {
                start: hour,
                stamp: 99,
            },
            &mut bytes,
        )
        .unwrap();
    (bytes, left_out)
}

fn day_built(hours: &[Vec<u8>]) -> (Vec<u8>, LeftOut) {
    let sources: Vec<&[u8]> = hours.iter().map(Vec::as_slice).collect();
    let mut bytes = Vec::new();
    let left_out = DayBuilder::day()
        .build(
            &sources,
            PeriodName {
                start: DAY,
                stamp: 199,
            },
            &mut bytes,
        )
        .unwrap();
    (bytes, left_out)
}

fn app_row(file: &mut PeriodFile, bytes: &[u8], name: &[u8]) -> usize {
    file.apps(bytes)
        .unwrap()
        .iter()
        .position(|(kind, key)| *kind == KeyKind::Executable && key == name)
        .unwrap()
}

#[test]
fn the_hour_keeps_the_source_of_a_minute_without_counts() {
    // Goal: a reader can still account for the original minute when its line counts are lost.
    // Method: remove the count column from a sealed minute. Build the hour from a real file,
    // whose inode the manifest can certify, and read the single source and its tick back.
    use crate::directory::tests::Scratch;
    use crate::lines::counts;
    use crate::minute::MINUTE_MAGIC;
    let minute = minute_file_of((1, HOUR * 60), [0], |_| vec![tool(0, 5, 1)]);
    let (mut columns, fields) = columns_of(&minute, MINUTE_MAGIC);
    columns.retain(|column| column.id != counts::MINUTE_COUNTS);
    let bytes = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let scratch = Scratch::new("source-without-counts");
    let path = scratch.0.join("minute");
    std::fs::write(&path, bytes).unwrap();
    let minute = std::fs::File::open(&path).unwrap();
    let mut hour = Vec::new();
    HourBuilder::hour()
        .build(
            &[&minute],
            PeriodName {
                start: HOUR,
                stamp: 99,
            },
            &mut hour,
        )
        .unwrap();
    let mut file = PeriodFile::read(hour.as_slice(), Period::Hour).unwrap();
    let mut sources = Vec::new();
    file.sources(hour.as_slice(), &mut sources).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!((sources[0].minute, sources[0].tick), (HOUR * 60, 1_000));
    let (entry, _) = file.column(hour.as_slice(), counts::PERIOD_COUNTS).unwrap();
    assert_eq!(entry.value_count, 0);
}

#[test]
fn an_hour_keeps_counts_even_when_it_cannot_certify_the_source_inode() {
    // Goal: counts and the source manifest can fail independently in either direction.
    // Method: build from bytes that carry all counts but lack an inode.
    use crate::lines::counts;
    let (hour, _) = hour_built(
        HOUR,
        &[minute_file_of((1, HOUR * 60), [0], |_| vec![tool(0, 5, 1)])],
    );
    let mut file = PeriodFile::read(hour.as_slice(), Period::Hour).unwrap();
    assert!(file.sources(hour.as_slice(), &mut Vec::new()).is_err());
    let (entry, _) = file.column(hour.as_slice(), counts::PERIOD_COUNTS).unwrap();
    assert!(entry.value_count > 0);
}

#[test]
fn a_build_never_reports_partial_member_counts_as_complete() {
    // Goal: a counted owner and an older one in the same span cannot silently share
    // the newer one's count. The reader needs to go back to the original ticks.
    // Method: remove the availability column from one run of a split minute and from
    // an hour. Each parent must report the affected columns as incomplete.
    use crate::minute::{MINUTE_MAGIC, members};
    let mut inputs = minutes(HOUR);
    let (mut columns, fields) = columns_of(&inputs[0], MINUTE_MAGIC);
    columns.retain(|column| column.id != members::MEMBERS);
    inputs[0] = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let (_, incomplete) = hour_built(HOUR, &inputs);
    assert!(incomplete.columns > 0);

    let (hour, _) = hour_built(HOUR, &minutes(HOUR));
    let magic = Period::Hour.magic();
    let (mut columns, fields) = columns_of(&hour, magic);
    let missing = ids::owner(Period::Day.input_level(), false, 0, Part::Evidence);
    columns.retain(|column| column.id != missing);
    let input = columns_written(&(columns, fields), magic).unwrap();
    let (_, incomplete) = day_built(&[input]);
    assert_eq!(incomplete.columns, 1);
}

#[test]
fn the_hour_refuses_a_zero_without_a_measured_member() {
    // Goal: a zero in a frame needs a measured member, just as a group second does.
    // Method: turn the single measured CPU observation into a missing one, leaving its
    // recorded zero intact. Rewrite the column with a matching checksum.
    check_conflicting_members(0, &[4, 1]);
}

#[test]
fn the_hour_refuses_members_in_an_absent_span() {
    // Goal: a frame cannot silently discard members of a span marked absent.
    // Method: give the empty span after the tool stopped one measured observation.
    check_conflicting_members(1, &[8]);
}

fn check_conflicting_members(span: usize, replacement: &[u8]) {
    let minute = minute_file_of((1, HOUR * 60), [0], |_| vec![tool(0, 0, 1)]);
    let (hour, _) = hour_built(HOUR, &[minute]);
    let magic = Period::Hour.magic();
    let (mut columns, fields) = columns_of(&hour, magic);
    let id = ids::owner(Level::Minute, true, 0, Part::Evidence);
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    assert_eq!(column.bytes[..2], [8, 0]);
    column
        .bytes
        .splice(span..=span, replacement.iter().copied());
    let bytes = columns_written(&(columns, fields), magic).unwrap();
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let read = hour.owner_summaries(bytes.as_slice(), Level::Minute, (0, true));

    assert_eq!(read, Err(crate::ReadError::Refused));
}

#[test]
fn two_runs_in_one_wall_minute_merge_into_its_summaries() {
    // Goal: an hour's minute summary covers every run that read the minute: its sums add, its
    // highest names the run and second that read it, and an App one run did not see takes the
    // other run's sums with the whole minute's time beneath them.
    // Method: build an hour from two runs that split minute 4, the second without tool 1 and
    // with tool 0 spiking at second 45, and read minute 4 back.
    let (bytes, _) = hour_built(HOUR, &minutes(HOUR));
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let runs = hour.runs(bytes.as_slice()).unwrap();
    let owners = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();

    let zero = owners[app_row(&mut hour, &bytes, b"tool-00000")][4].unwrap();
    let one = owners[app_row(&mut hour, &bytes, b"tool-00001")][4].unwrap();
    let totals = hour.header.totals(Period::Hour, Level::Minute)[4];
    assert_eq!(runs, [[1; 16], [2; 16]]);
    assert_eq!(zero.sum, 60 * 1_000_000 + 50 * 1_000_000);
    assert_eq!(
        zero.high.unwrap().name,
        Name {
            offset: 4 * 60 + 45,
            run: 1,
            part: 0,
            tick: 1_045
        }
    );
    assert_eq!(one.sum, 30 * 1_000_000);
    assert_eq!(totals.seconds, 60);
    assert_eq!(totals.elapsed_ns, 60 * 1_000_000_000);
}

#[test]
fn a_whole_mac_series_first_reading_names_the_earlier_run_s_first_second() {
    // Goal: an hour's minute summary of a whole-Mac series keeps the first reading of the
    // minute across the runs that split it, with the second and the run that read it, so a
    // hold on the span's start reaches it (AC #2, review SP12 and T3).
    // Method: build the hour from two runs that split minute 4 and read CPU 0's minute 4.
    let (bytes, _) = hour_built(HOUR, &minutes(HOUR));
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::Minute,
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let first = summaries[0].1[4].first.unwrap();
    assert_eq!(first.reading.value, 10);
    assert_eq!(
        first.name,
        Name {
            offset: 4 * 60,
            run: 0,
            part: 0,
            tick: 1_000
        }
    );
}

#[test]
fn a_process_group_s_summary_adds_the_runs_that_split_its_minute() {
    // Goal: a process group's minute summary covers every run that read the minute, as an
    // App's does (AC #2, review SP12).
    // Method: build the hour from two runs that split minute 4, the second with tool 0 spiking
    // at second 45, and read tool 0's group over minute 4.
    let (bytes, _) = hour_built(HOUR, &minutes(HOUR));
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let app = app_row(&mut hour, &bytes, b"tool-00000");
    let group = hour
        .groups(bytes.as_slice())
        .unwrap()
        .iter()
        .position(|(owner, name)| usize::try_from(*owner).unwrap() == app && name == b"tool-00000")
        .unwrap();

    let owners = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, true))
        .unwrap();

    let summary = owners[group][4].unwrap();
    assert_eq!(summary.sum, 60 * 1_000_000 + 50 * 1_000_000);
    assert_eq!(summary.high.unwrap().name.run, 1);
    assert_eq!(summary.high.unwrap().name.offset, 4 * 60 + 45);
}

#[test]
fn withheld_time_adds_across_the_runs_that_split_a_minute() {
    // Goal: the time in which an App's every member was withheld adds across the runs that
    // read a minute, so its mean over the minute leaves out both runs' unknown seconds (AC #2,
    // review SP12).
    // Method: build an hour from two runs that split minute 4, each withholding tool 0's CPU
    // for one second, and read tool 0's minute 4.
    let withheld_at = |withheld: u64| {
        move |offset: u64| {
            let mut process = tool(0, 1, 1);
            if offset == withheld {
                process.usage.withhold(USER_NS, Absence::Refused);
            }
            vec![process]
        }
    };
    let minutes = [
        minute_file_of((1, HOUR * 60 + 4), 0..30, withheld_at(10)),
        minute_file_of((2, HOUR * 60 + 4), 30..60, withheld_at(40)),
    ];
    let (bytes, _) = hour_built(HOUR, &minutes);
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let owners = hour
        .owner_summaries(bytes.as_slice(), Level::Minute, (0, false))
        .unwrap();

    let summary = owners[app_row(&mut hour, &bytes, b"tool-00000")][4].unwrap();
    assert_eq!(summary.withheld, 2_000_000_000);
    assert_eq!(summary.partial, 2);
    assert_eq!(summary.sum, 58 * 1_000_000);
}

#[test]
fn a_whole_mac_series_keeps_its_hour_s_highest_and_its_run() {
    // Goal: an hour's ten-second summary of a whole-Mac series keeps the exact highest and
    // names its second and run, so a hold reaches it.
    // Method: build the hour and read CPU 0's span holding second 4:45.
    let (bytes, _) = hour_built(HOUR, &minutes(HOUR));
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::TenSeconds,
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let high = summaries[0].1[4 * 6 + 4].high.unwrap();
    assert_eq!(high.reading.value, 60);
    assert_eq!(high.name.run, 1);
    assert_eq!(high.name.offset, 4 * 60 + 45);
    assert!(summaries[0].1[3 * 6].high.is_none());
}

/// The second CPU core's instance of `CPU_USER`.
const CPU_USER_CORE_1: Series = Series {
    reading: 30,
    instance: 1,
};
/// The ten-second span from 4:40 to 4:50 of an hour.
const SPLIT_SPAN: usize = 4 * 6 + 4;

/// Run 1 reads minute 4 of `HOUR` up to 4:44 and run 2 from 4:44, so both read `SPLIT_SPAN`.
/// Each second holds tool 0 at a millisecond of CPU, 51 at 4:45, CPU 0 at 10, 60 at 4:45, and
/// CPU 1 at 20, 90 at 4:47, except that run 2's first second holds no tool, since an App has no
/// rate at the first tick after a restart.
fn minutes_splitting_a_span() -> [Vec<u8>; 2] {
    let tool_0 = |offset: u64| vec![tool(0, if offset == 45 { 51 } else { 1 }, 1)];
    let core_1 = |offset: u64, second: &mut Second| {
        second.machine.push(MachineValue {
            series: CPU_USER_CORE_1,
            value: if offset == 47 { 90 } else { 20 },
        });
    };
    let restarted_tool_0 = |offset: u64| if offset == 44 { vec![] } else { tool_0(offset) };
    [
        minute_file_reading((1, 0, HOUR * 60 + 4, &FACTS_NONE), 0..44, tool_0, core_1),
        minute_file_reading(
            (2, 0, HOUR * 60 + 4, &FACTS_NONE),
            44..60,
            restarted_tool_0,
            core_1,
        ),
    ]
}

#[test]
fn a_whole_mac_series_first_reading_names_the_earlier_run_of_a_split_ten_seconds() {
    // Goal: a whole-Mac series' ten-second summary covers every run that read the span, so its
    // first reading is the earlier run's (AC #2).
    // Method: build the hour from two runs that split the span 4:40 to 4:50 and read CPU 0's
    // first reading of it.
    let (bytes, _) = hour_built(HOUR, &minutes_splitting_a_span());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::TenSeconds,
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let first = summaries[0].1[SPLIT_SPAN].first.unwrap();
    assert_eq!(first.reading.value, 10);
    assert_eq!(
        first.name,
        Name {
            offset: 4 * 60 + 40,
            run: 0,
            part: 0,
            tick: 1_040
        }
    );
}

#[test]
fn a_whole_mac_series_highest_names_the_later_run_of_a_split_ten_seconds() {
    // Goal: a whole-Mac series' ten-second summary keeps the highest of every run that read
    // the span, with the run and second that read it (AC #2).
    // Method: build the hour from two runs that split the span 4:40 to 4:50, the later one
    // reading CPU 0's highest at 4:45, and read CPU 0's highest of the span.
    let (bytes, _) = hour_built(HOUR, &minutes_splitting_a_span());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::TenSeconds,
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let high = summaries[0].1[SPLIT_SPAN].high.unwrap();
    assert_eq!(high.reading.value, 60);
    assert_eq!(
        high.name,
        Name {
            offset: 4 * 60 + 45,
            run: 1,
            part: 0,
            tick: 1_045
        }
    );
}

/// The two runs of `minutes_splitting_a_span`, fan 0 spinning at 1,000 rpm but for 2,500 at
/// second 47, which the later run reads.
fn minutes_splitting_a_span_of_a_fan() -> [Vec<u8>; 2] {
    let fan = |offset: u64, second: &mut Second| {
        let rpm: f64 = if offset == 47 { 2_500.0 } else { 1_000.0 };
        second.machine.push(MachineValue {
            series: Series {
                reading: code("fan_rpm"),
                instance: 0,
            },
            value: rpm.to_bits().cast_signed(),
        });
    };
    [
        minute_file_reading((1, 0, HOUR * 60 + 4, &FACTS_NONE), 0..44, |_| vec![], fan),
        minute_file_reading((2, 0, HOUR * 60 + 4, &FACTS_NONE), 44..60, |_| vec![], fan),
    ]
}

#[test]
fn a_line_s_ten_seconds_keep_the_earlier_run_s_first_and_the_later_run_s_highest() {
    // Goal: an hour keeps each drawn line's summary over every run that read the span, its
    // first from the earlier run and its highest from the later, each with its second, so a
    // chart of an hour draws the line and finds its peak (TASK-224 AC #1).
    // Method: build the hour from two runs that split the span 4:40 to 4:50, the later one
    // reading fan 0's highest at 4:47, and read the fan's line of the span.
    let (bytes, _) = hour_built(HOUR, &minutes_splitting_a_span_of_a_fan());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::TenSeconds,
            Summarized::line(Line::FanSpeed(0).code()).unwrap(),
        )
        .unwrap();

    let span = summaries[0].1[SPLIT_SPAN];
    let (first, high) = (span.first.unwrap(), span.high.unwrap());
    assert_eq!(
        (first.reading.value, first.name),
        (
            1_000_f64.to_bits().cast_signed(),
            Name {
                offset: 4 * 60 + 40,
                run: 0,
                part: 0,
                tick: 1_040
            }
        )
    );
    assert_eq!(
        (high.reading.value, high.name),
        (
            2_500_f64.to_bits().cast_signed(),
            Name {
                offset: 4 * 60 + 47,
                run: 1,
                part: 0,
                tick: 1_047
            }
        )
    );
}

#[test]
fn an_app_s_summary_adds_the_runs_that_split_its_ten_seconds() {
    // Goal: an App's ten-second summary covers every run that read the span: its sum, which
    // gives its mean over the span's seconds, adds both runs' seconds, and its highest names
    // the run and second that read it (AC #2).
    // Method: build the hour from two runs that split the span 4:40 to 4:50, the later one with
    // tool 0 spiking at 4:45, and read tool 0's summary of the span.
    let (bytes, _) = hour_built(HOUR, &minutes_splitting_a_span());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let owners = hour
        .owner_summaries(bytes.as_slice(), Level::TenSeconds, (0, false))
        .unwrap();

    let summary = owners[app_row(&mut hour, &bytes, b"tool-00000")][SPLIT_SPAN].unwrap();
    let high = summary.high.unwrap();
    let totals = hour.header.totals(Period::Hour, Level::TenSeconds)[SPLIT_SPAN];
    assert_eq!(summary.sum, (4 + 51 + 4) * 1_000_000);
    assert_eq!(totals.seconds, 10);
    assert_eq!(high.reading.value, 51 * 1_000_000);
    assert_eq!(
        high.name,
        Name {
            offset: 4 * 60 + 45,
            run: 1,
            part: 0,
            tick: 1_045
        }
    );
}

#[test]
fn each_core_of_a_whole_mac_series_keeps_its_own_summary() {
    // Goal: a series read once per core keeps a summary for each core, so one core's first
    // reading and highest are neither lost nor taken for another's (AC #2).
    // Method: build the hour from two runs that split the span 4:40 to 4:50, CPU 1 reading its
    // highest at 4:47 in the later run, and read CPU 1's summary of the span.
    let (bytes, _) = hour_built(HOUR, &minutes_splitting_a_span());
    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();

    let summaries = hour
        .summaries(
            bytes.as_slice(),
            Level::TenSeconds,
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let (instance, core_1) = &summaries[1];
    let first = core_1[SPLIT_SPAN].first.unwrap();
    let high = core_1[SPLIT_SPAN].high.unwrap();
    assert_eq!(*instance, 1);
    assert_eq!(first.reading.value, 20);
    assert_eq!(first.name.offset, 4 * 60 + 40);
    assert_eq!(high.reading.value, 90);
    assert_eq!(
        high.name,
        Name {
            offset: 4 * 60 + 47,
            run: 1,
            part: 0,
            tick: 1_047
        }
    );
}

#[test]
fn the_order_of_the_minute_files_changes_nothing() {
    // Goal: an hour's file is the same whichever order the seal lists its minute files in, so a
    // rebuild after a recovered minute gives the same summaries.
    // Method: build the hour from its minute files in two orders and compare the bytes.
    let mut minutes = minutes(HOUR);
    let (forward, _) = hour_built(HOUR, &minutes);
    minutes.reverse();

    assert_eq!(hour_built(HOUR, &minutes).0, forward);
}

#[test]
fn a_minute_file_of_another_hour_is_left_out_and_counted() {
    // Goal: a build never mixes another hour's readings into this one, and says so.
    // Method: add a minute file of the next hour to the build.
    let mut minutes = minutes(HOUR);
    minutes.push(minute_file((1, HOUR + 1, 0), 0..10, 1, 0));

    let (bytes, left_out) = hour_built(HOUR, &minutes);

    let hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    assert_eq!(left_out.inputs, 1);
    assert_eq!(hour.header.left_out.inputs, 1);
    assert_eq!(hour.header.places, (1 << 4) | (1 << 5));
}

#[test]
fn a_day_merges_its_hours_into_ten_minute_spans() {
    // Goal: a day's ten-minute summary adds every hour's minutes within it, and its highest
    // names the second of the day and the run that read it.
    // Method: build hours 0 and 2 of the day from the same minutes and read the day's span of
    // minutes 0 to 9 of hour 2.
    let hours: Vec<Vec<u8>> = [0, 2]
        .iter()
        .map(|&hour| hour_built(HOUR + hour, &minutes(HOUR + hour)).0)
        .collect();

    let (bytes, left_out) = day_built(&hours);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let owners = day
        .owner_summaries(bytes.as_slice(), Level::TenMinutes, (0, false))
        .unwrap();
    let zero = owners[app_row(&mut day, &bytes, b"tool-00000")][2 * 6].unwrap();
    let totals = day.header.totals(Period::Day, Level::TenMinutes)[2 * 6];
    assert_eq!(left_out, LeftOut::default());
    assert_eq!(day.header.places, (1 << 0) | (1 << 2));
    assert_eq!(zero.sum, 2 * 60 * 1_000_000 + 50 * 1_000_000);
    assert_eq!(zero.high.unwrap().name.offset, 2 * 3_600 + 4 * 60 + 45);
    assert_eq!(zero.high.unwrap().name.run, 1);
    assert_eq!(totals.seconds, 120);
    assert!(owners[0][6].is_none());
}

#[test]
fn a_day_merges_its_hours_into_hour_spans() {
    // Goal: a day's hour summary is the exact merge of the hour's ten-minute spans, so a chart
    // of a month reads one point a pixel and still keeps each hour's highest and its second.
    // Method: build hours 0 and 2 of the day from the same minutes and read the day's span of
    // hour 2, at both levels.
    let hours: Vec<Vec<u8>> = [0, 2]
        .iter()
        .map(|&hour| hour_built(HOUR + hour, &minutes(HOUR + hour)).0)
        .collect();

    let (bytes, _) = day_built(&hours);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let row = app_row(&mut day, &bytes, b"tool-00000");
    let tens = day
        .owner_summaries(bytes.as_slice(), Level::TenMinutes, (0, false))
        .unwrap();
    let hours = day
        .owner_summaries(bytes.as_slice(), Level::Hour, (0, false))
        .unwrap();
    let ten = tens[row][2 * 6].unwrap();
    let hour = hours[row][2].unwrap();
    let totals = day.header.totals(Period::Day, Level::Hour)[2];
    assert_eq!(hours[row].len(), 24);
    assert_eq!(hour.sum, ten.sum);
    assert_eq!(hour.high, ten.high);
    assert_eq!(hour.high.unwrap().name.offset, 2 * 3_600 + 4 * 60 + 45);
    assert_eq!(totals.seconds, 120);
    assert!(hours[row][1].is_none());
}

#[test]
fn a_day_keeps_a_line_s_first_and_highest_of_each_hour() {
    // Goal: a day keeps each drawn line's hour summary from its hour files, so a chart of a
    // month draws the line and still finds the second of its peak (TASK-224 AC #1).
    // Method: build hour 0 of the day from two runs of fan 0, the later one reading its highest
    // at 4:47, build the day from it, and read the fan's line of hour 0.
    let (hour, _) = hour_built(HOUR, &minutes_splitting_a_span_of_a_fan());

    let (bytes, _) = day_built(&[hour]);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let summaries = day
        .summaries(
            bytes.as_slice(),
            Level::Hour,
            Summarized::line(Line::FanSpeed(0).code()).unwrap(),
        )
        .unwrap();
    let span = summaries[0].1[0];
    let (first, high) = (span.first.unwrap(), span.high.unwrap());
    assert_eq!(
        (first.reading.value, first.name),
        (
            1_000_f64.to_bits().cast_signed(),
            Name {
                offset: 4 * 60,
                run: 0,
                part: 0,
                tick: 1_000
            }
        )
    );
    assert_eq!(
        (high.reading.value, high.name),
        (
            2_500_f64.to_bits().cast_signed(),
            Name {
                offset: 4 * 60 + 47,
                run: 1,
                part: 0,
                tick: 1_047
            }
        )
    );
}

#[test]
fn a_line_s_kept_spans_hold_the_first_and_the_highest_of_every_run_that_read_them() {
    // Goal: each span an hour or a day keeps of a drawn line holds the first and the highest
    // value `line_value` computes over every run that read the span, the highest named by its
    // offset, run, part and tick, whatever seconds the runs read, missed or read twice
    // (TASK-224 AC #1).
    // Method: random runs of the first ten minutes of an hour, each second reading two CPUs'
    // ticks and a fan's speed from a few values, so values tie, sealed into minute files and
    // built into the hour and its day, against each second's lines computed by `line_value`.
    let mut random = Random(0x11E5);

    for case in 0..64 {
        let runs: Vec<Vec<RunSecond>> = (1..=1 + random.below(3))
            .map(|identity| run_random(&mut random, u8::try_from(identity).unwrap()))
            .collect();
        let minutes: Vec<Vec<u8>> = runs.iter().zip(1..).flat_map(run_minutes).collect();
        let (hour, _) = hour_built(HOUR, &minutes);
        let (day, _) = day_built(std::slice::from_ref(&hour));

        for (period, bytes) in [(Period::Hour, &hour), (Period::Day, &day)] {
            for &level in period.levels() {
                assert_eq!(
                    line_spans_read(period, level, bytes),
                    line_spans_computed(period, level, &runs),
                    "case {case}, {period:?} at {level:?}, of the runs {runs:?}"
                );
            }
        }
    }
}

/// One second a run of `run_random` read: its offset in `HOUR`, the part of the run whose file
/// holds it, its tick, and its whole-Mac readings sorted by series, as a line reads them.
#[derive(Debug)]
struct RunSecond {
    offset: u64,
    part: u32,
    tick: Tick,
    machine: Vec<MachineValue>,
}

/// A run of identity `identity` that reads up to 150 seconds from a random second of the first
/// ten minutes of `HOUR`, missing about one tick in eight but its first, in a new part each wall
/// minute. A tick after a missed tick has no elapsed time, as the collector writes it.
fn run_random(random: &mut Random, identity: u8) -> Vec<RunSecond> {
    let start = u64::try_from(random.below(600)).unwrap();
    let length = 1 + u64::try_from(random.below(150)).unwrap();
    let mut seconds: Vec<RunSecond> = Vec::new();
    for count in 0..length {
        if count > 0 && random.below(8) == 0 {
            continue;
        }
        let offset = start + count;
        let follows = seconds
            .last()
            .is_some_and(|previous| previous.offset + 1 == offset);
        let elapsed_ns = follows.then_some(1_000_000_000);
        let tick = Tick {
            tick: u64::from(identity) * 1_000 + count,
            wall_ns: (HOUR * 3_600 + offset) * 1_000_000_000,
            continuous_ns: (count + 1) * 1_000_000_000,
            awake_ns: (count + 1) * 1_000_000_000,
            elapsed_ns,
            sources: 0,
        };
        seconds.push(RunSecond {
            offset,
            part: u32::try_from(offset / 60 - start / 60).unwrap(),
            tick,
            machine: machine_random(random),
        });
    }
    seconds
}

/// Two CPUs' ticks of a second, each busy 0 to 30 of 100, and fan 0 at 500 to 2,000 rpm, each
/// from a few values, sorted by series.
fn machine_random(random: &mut Random) -> Vec<MachineValue> {
    let value = |name: &str, instance: u32, value: i64| MachineValue {
        series: Series {
            reading: code(name),
            instance,
        },
        value,
    };
    let mut machine = Vec::new();
    for cpu in 0..2 {
        let user = i64::try_from(random.below(4)).unwrap() * 10;
        let system = i64::try_from(random.below(2)).unwrap() * 5;
        machine.extend([
            value("cpu_user_ticks", cpu, user),
            value("cpu_system_ticks", cpu, system),
            value("cpu_nice_ticks", cpu, 0),
            value("cpu_idle_ticks", cpu, 100 - user - system),
        ]);
    }
    let rpm = f64::from(u32::try_from(random.below(4)).unwrap() + 1) * 500.0;
    machine.push(value("fan_rpm", 0, rpm.to_bits().cast_signed()));
    machine.sort_by_key(|one| one.series);
    machine
}

/// The minute files of run `run`, whose identity's bytes are all `identity`, one for each wall
/// minute it read.
fn run_minutes((run, identity): (&Vec<RunSecond>, u8)) -> Vec<Vec<u8>> {
    let mut minutes: Vec<u64> = run.iter().map(|second| second.offset / 60).collect();
    minutes.dedup();
    minutes
        .into_iter()
        .map(|minute| {
            let offsets = run
                .iter()
                .filter(|second| second.offset / 60 == minute)
                .map(|second| second.offset % 60);
            let read = |offset: u64, second: &mut Second| {
                let one = run
                    .iter()
                    .find(|one| one.offset == minute * 60 + offset)
                    .unwrap();
                second.tick = one.tick;
                second.machine.clear();
                second.machine.extend_from_slice(&one.machine);
            };
            let part = run
                .iter()
                .find(|second| second.offset / 60 == minute)
                .unwrap()
                .part;
            minute_file_reading(
                (identity, part, HOUR * 60 + minute, &FACTS_NONE),
                offsets,
                |_| vec![],
                read,
            )
        })
        .collect()
}

/// The summaries `period`'s file `bytes` keeps at `level` of each line, by line code and
/// instance, leaving out an instance with no reading in any span, which a reader cannot tell
/// from an instance the file does not hold.
fn line_spans_read(
    period: Period,
    level: Level,
    bytes: &[u8],
) -> BTreeMap<(u16, u32), Vec<SeriesSummary>> {
    let mut file = PeriodFile::read(bytes, period).unwrap();
    let lines: Vec<Summarized> = file
        .summarized(level)
        .filter(|summarized| summarized.is_line())
        .collect();
    let mut spans = BTreeMap::new();
    for line in lines {
        let code = line.code();
        let summaries = file.summaries(bytes, level, line).unwrap();
        for (instance, summaries) in summaries {
            if summaries.iter().any(|summary| summary.first.is_some()) {
                spans.insert((code, instance), summaries);
            }
        }
    }
    spans
}

/// The summaries of each line at `level` of `period` that `line_value` computes from the seconds
/// of `runs`, whose run table lists them in order, by line code and instance: each span's first
/// is its reading of the earliest name, and its highest its highest value, of the earliest name
/// among equals.
fn line_spans_computed(
    period: Period,
    level: Level,
    runs: &[Vec<RunSecond>],
) -> BTreeMap<(u16, u32), Vec<SeriesSummary>> {
    let mut read: BTreeMap<(u16, u32), Vec<Vec<Named>>> = BTreeMap::new();
    for (run, seconds) in (0..).zip(runs) {
        for second in seconds {
            let readings = SecondReadings::new(&second.tick, &second.machine, None, &[]);
            let name = Name {
                offset: u32::try_from(second.offset).unwrap(),
                run,
                part: second.part,
                tick: second.tick.tick,
            };
            let span = usize::try_from(second.offset / level.span_seconds()).unwrap();
            line_each(&readings, |line| {
                let Some(value) = line_value(line, &readings) else {
                    return;
                };
                let reading = Reading {
                    value: value.to_bits().cast_signed(),
                    elapsed: 1,
                };
                read.entry((line.code(), line.instance()))
                    .or_insert_with(|| vec![Vec::new(); period.spans(level)])[span]
                    .push(Named { reading, name });
            });
        }
    }
    read.into_iter()
        .map(|(line, spans)| {
            (
                line,
                spans.iter().map(|named| span_summary(named)).collect(),
            )
        })
        .collect()
}

/// The battery's charge, a whole-Mac reading a minute file holds none of where every read of the
/// battery failed.
const BATTERY_CHARGE: Series = Series {
    reading: 60,
    instance: 0,
};

/// Minute `minute` of `hour`, read by run 1 from 0 to 59 s with one tool, holding the battery's
/// charge of 80 at second 20 where `battery` says so.
fn minute_of_battery(hour: u64, minute: u64, battery: bool) -> Vec<u8> {
    let reading = |offset, second: &mut Second| {
        second
            .machine
            .extend((battery && offset == 20).then_some(MachineValue {
                series: BATTERY_CHARGE,
                value: 80,
            }));
    };
    minute_file_reading(
        (1, 0, hour * 60 + minute, &FACTS_NONE),
        0..60,
        |_| vec![tool(0, 1, 1)],
        reading,
    )
}

#[test]
fn an_hour_of_a_minute_that_never_read_a_reading_counts_no_column_left_out() {
    // Goal: a minute that holds none of a reading another minute of its hour holds, as a battery
    // whose reads failed leaves, is whole: the hour leaves nothing out, counts nothing
    // and keeps the other minute's reading.
    // Method: build an hour from a minute holding the battery's charge and one without it.
    let minutes = [
        minute_of_battery(HOUR, 4, true),
        minute_of_battery(HOUR, 5, false),
    ];

    let (bytes, left_out) = hour_built(HOUR, &minutes);

    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let charge = hour
        .summaries(
            bytes.as_slice(),
            Level::Minute,
            Summarized::reading(BATTERY_CHARGE.reading).unwrap(),
        )
        .unwrap();
    assert_eq!(left_out, LeftOut::default());
    assert_eq!(charge.len(), 1);
    assert_eq!(charge[0].1[4].first.unwrap().reading.value, 80);
    assert!(charge[0].1[5].first.is_none());
}

#[test]
fn a_day_of_an_hour_that_never_read_a_reading_counts_no_column_left_out() {
    // Goal: an hour that holds none of a reading another hour of its day holds is whole: the
    // day leaves nothing out, counts nothing and keeps the other hour's reading.
    // Method: build hour 0 from a minute holding the battery's charge, hour 1 from one without
    // it, and the day from both.
    let hours = [
        hour_built(HOUR, &[minute_of_battery(HOUR, 4, true)]).0,
        hour_built(HOUR + 1, &[minute_of_battery(HOUR + 1, 4, false)]).0,
    ];

    let (bytes, left_out) = day_built(&hours);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let charge = day
        .summaries(
            bytes.as_slice(),
            Level::Hour,
            Summarized::reading(BATTERY_CHARGE.reading).unwrap(),
        )
        .unwrap();
    assert_eq!(left_out, LeftOut::default());
    assert_eq!(charge.len(), 1);
    assert_eq!(charge[0].1[0].first.unwrap().reading.value, 80);
    assert!(charge[0].1[1].first.is_none());
}

#[test]
fn a_day_takes_the_later_of_two_files_of_one_hour() {
    // Goal: an hour rebuilt after a recovered minute counts once in its day, as its newer file.
    // Method: build hour 3 twice, the newer with one more minute, and build the day from both.
    let mut later = minutes(HOUR + 3);
    let (older, _) = hour_built(HOUR + 3, &later);
    later.push(minute_file((1, HOUR + 3, 6), 0..60, 2, 0));
    let sources: Vec<&[u8]> = later.iter().map(Vec::as_slice).collect();
    let mut newer = Vec::new();
    HourBuilder::hour()
        .build(
            &sources,
            PeriodName {
                start: HOUR + 3,
                stamp: 150,
            },
            &mut newer,
        )
        .unwrap();

    let (bytes, left_out) = day_built(&[newer, older]);

    let day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let totals = day.header.totals(Period::Day, Level::TenMinutes)[3 * 6];
    assert_eq!(left_out.inputs, 1);
    assert_eq!(totals.seconds, 180);
}

#[test]
fn an_hour_reads_a_small_minute_once_for_all_of_its_columns() {
    // A minute that fits the first read needs no more reads, even across both levels.
    // Count the reads of two different minutes taken in reverse order.
    let minutes = [
        minute_file_of((1, HOUR * 60 + 1), [0], |_| vec![tool(1, 2, 1)]),
        minute_file_of((2, HOUR * 60), [0], |_| vec![tool(2, 3, 1)]),
    ];
    let sources = minutes
        .each_ref()
        .map(|bytes| crate::test_files::ReadsCounted {
            bytes,
            reads: std::cell::Cell::new(0),
        });
    let mut bytes = Vec::new();
    let name = PeriodName {
        start: HOUR,
        stamp: 99,
    };

    let left_out = HourBuilder::hour()
        .build(&sources.each_ref(), name, &mut bytes)
        .unwrap();

    assert_eq!(left_out, LeftOut::default());
    assert_eq!(sources[0].reads.get(), 1);
    assert_eq!(sources[1].reads.get(), 1);
}

#[test]
fn a_retry_reads_the_new_minute_at_the_same_position() {
    // A failed build can leave a checked header in the reader. Retry with a
    // replacement at that position and compare with a fresh build of it alone.
    use crate::test_files::FailingSource;
    let first = minute_file((1, HOUR, 0), 0..2, 1, 0);
    let good = FailingSource {
        bytes: &first,
        fails_from: u64::MAX,
    };
    let failed = FailingSource {
        bytes: &first,
        fails_from: 0,
    };
    let mut builder = HourBuilder::hour();
    let mut bytes = Vec::new();
    let name = PeriodName {
        start: HOUR,
        stamp: 99,
    };
    let error = builder
        .build(&[&good, &failed], name, &mut bytes)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Other);
    let second = minute_file((2, HOUR, 1), 0..4, 3, 0);
    bytes.clear();

    let left_out = builder
        .build(&[second.as_slice()], name, &mut bytes)
        .unwrap();

    assert_eq!((bytes, left_out), hour_built(HOUR, &[second]));
}

#[test]
fn member_counts_do_not_carry_over_to_the_next_hour() {
    // Goal: a position names a minute only for the duration of one build.
    // Method: change the number of seconds in the same slot without changing the table size.
    let first = minute_file((1, HOUR, 0), 0..2, 1, 0);
    let next = minute_file((1, HOUR + 1, 0), 0..4, 1, 0);
    let mut builder = HourBuilder::hour();
    let mut bytes = Vec::new();
    let name = |start| PeriodName { start, stamp: 99 };
    builder
        .build(&[first.as_slice()], name(HOUR), &mut bytes)
        .unwrap();
    bytes.clear();

    let losses = builder
        .build(&[next.as_slice()], name(HOUR + 1), &mut bytes)
        .unwrap();

    assert_eq!((bytes, losses), hour_built(HOUR + 1, &[next]));
}

#[test]
fn an_hour_keeps_minutes_past_the_header_room_without_allocating() {
    // Alternate a small input with one whose directory exceeds the first read,
    // and a second small part after the first sixty positions.
    let small = minute_file((1, HOUR, 0), 0..2, 1, 0);
    let large = minute_file((2, HOUR, 1), 0..1, 1, 0);
    let mut inputs = columns_of(&large, crate::minute::MINUTE_MAGIC);
    for id in u64::MAX - 2_048..u64::MAX {
        inputs.0.push(crate::test_files::Column {
            id,
            form: crate::column::FORM_UNSIGNED,
            count: 1,
            bytes: vec![1],
            frames: None,
        });
    }
    let large = columns_written(&inputs, crate::minute::MINUTE_MAGIC).unwrap();
    let last = minute_file((3, HOUR, 1), 1..3, 2, 0);
    let mut sources = [small.as_slice(); 61];
    sources[1] = &large;
    sources[60] = &last;
    let mut builder = HourBuilder::hour();
    let mut bytes = Vec::with_capacity(8 << 20);
    let name = PeriodName {
        start: HOUR,
        stamp: 99,
    };

    let calls = allocator_calls_in(|| {
        let left_out = builder.build(&sources, name, &mut bytes).unwrap();
        assert_eq!(left_out.inputs, 58);
        assert_eq!(left_out.columns, 0);
    });

    assert_eq!(calls, 0);
    let file = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    assert_eq!(file.header.runs, 3);
}

#[test]
fn each_builder_reserves_at_most_512_mib() {
    // Goal: caches fit within the startup reservation even if macOS never backs every page.
    // Method: count the outstanding bytes requested by each constructor in isolation.
    use crate::allocator_count::bytes_kept_by;
    let mut hour = None;
    let hour_bytes = bytes_kept_by(|| hour = Some(HourBuilder::hour()));
    drop(hour);
    let mut day = None;
    let day_bytes = bytes_kept_by(|| day = Some(DayBuilder::day()));
    drop(day);
    eprintln!("hour {hour_bytes} bytes, day {day_bytes} bytes");
    assert!(hour_bytes <= 512 << 20);
    assert!(day_bytes <= 512 << 20);
}

#[test]
fn building_an_hour_allocates_nothing() {
    // Goal: the collector's seal thread builds every ended hour, so a build may not allocate
    // (coding-style.md, Memory).
    // Method: make the builder and an output with room for the file, then count the allocator's
    // calls over two builds of an hour of three minute files that hold every line.
    let minutes = minutes_of_every_line(HOUR);
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut builder = HourBuilder::hour();
    let mut bytes = Vec::with_capacity(8 << 20);

    let calls = allocator_calls_in(|| {
        for _build in 0..2 {
            bytes.clear();
            builder
                .build(
                    &sources,
                    PeriodName {
                        start: HOUR,
                        stamp: 99,
                    },
                    &mut bytes,
                )
                .unwrap();
        }
    });

    assert_eq!(calls, 0);
    assert!(PeriodFile::read(bytes.as_slice(), Period::Hour).is_ok());
}

#[test]
fn building_a_day_allocates_nothing() {
    // Goal: the seal thread builds every ended day too, so that build may not allocate either.
    // Method: make the builder and an output with room, then count the allocator's calls over
    // two builds of a day of two hour files that hold every line.
    let hours: Vec<Vec<u8>> = [0, 1]
        .iter()
        .map(|&hour| hour_built(HOUR + hour, &minutes_of_every_line(HOUR + hour)).0)
        .collect();
    let sources: Vec<&[u8]> = hours.iter().map(Vec::as_slice).collect();
    let mut builder = DayBuilder::day();
    let mut bytes = Vec::with_capacity(8 << 20);

    let calls = allocator_calls_in(|| {
        for _build in 0..2 {
            bytes.clear();
            builder
                .build(
                    &sources,
                    PeriodName {
                        start: DAY,
                        stamp: 99,
                    },
                    &mut bytes,
                )
                .unwrap();
        }
    });

    assert_eq!(calls, 0);
    assert!(PeriodFile::read(bytes.as_slice(), Period::Day).is_ok());
}

#[test]
fn an_hour_and_a_day_hold_every_line_a_chart_draws_at_every_level() {
    // Goal: every whole-Mac line a page reads keeps its summaries in the hour and the day
    // files, at each of their levels (TASK-224 AC #1).
    // Method: build an hour from minutes that read every reading a line reads, and its day,
    // and compare the line codes each level's summaries name with every line the full second
    // draws.
    let (hour, _) = hour_built(HOUR, &minutes_of_every_line(HOUR));
    let (day, _) = day_built(std::slice::from_ref(&hour));
    let drawn: BTreeSet<u16> = crate::lines::tests::full_second_lines()
        .iter()
        .map(|line| line.code())
        .collect();

    let mut held = Vec::new();
    for (period, bytes) in [(Period::Hour, &hour), (Period::Day, &day)] {
        let file = PeriodFile::read(bytes.as_slice(), period).unwrap();
        for &level in period.levels() {
            let codes: BTreeSet<u16> = file
                .summarized(level)
                .filter(|summarized| summarized.is_line())
                .map(Summarized::code)
                .collect();
            held.push(((period, level), codes));
        }
    }

    let expected: Vec<_> = held
        .iter()
        .map(|&(file, _)| (file, drawn.clone()))
        .collect();
    assert_eq!(held, expected);
}

#[test]
fn an_hour_reads_members_once_per_table_even_across_chunks() {
    // Goal: neither a new measure nor another level calls for another pass over the members.
    // Method: count reads of the members column of a minute that spans several chunks.
    assert_eq!(hour_column_reads(1_600, crate::minute::ids::MEMBERS), 2);
}

#[test]
fn an_hour_shares_equal_member_counts_without_losing_different_measures() {
    // Goal: a busy hour keeps each measure's evidence without rereading the members.
    // Method: use the same minute in twelve input positions. The last tool lacks one
    // reading in the last span. Compare every measure with an independent count.
    use crate::minute::{MinuteFile, ids};
    let bytes = hour_column_minute(1_600);
    let (source, length) = counted_column(&bytes, ids::MEMBERS);
    let mut plain = MinuteFile::read(bytes.as_slice()).unwrap();
    let apps = plain.apps(bytes.as_slice()).unwrap().len();
    let groups = plain.groups(bytes.as_slice(), apps).unwrap().len();
    let tables = [(false, apps), (true, groups)];
    let mut hour = MinuteFile::for_hour();

    for index in 0..12 {
        hour.read_input(index, &source).unwrap();
        for (group, owners) in tables {
            hour.app_summaries_check(&source, (0, group), owners)
                .unwrap();
        }
    }

    for index in [11, 0] {
        hour.read_input(index, &source).unwrap();
        for (group, owners) in tables {
            for measure in 0..crate::summary::MEASURES.len() {
                let column = (measure, group);
                assert_eq!(
                    hour.app_summaries(&source, column, owners).unwrap(),
                    plain
                        .app_summaries(bytes.as_slice(), column, owners)
                        .unwrap()
                );
            }
        }
    }
    assert_eq!(source.read.get(), 12 * 2 * length);
}

#[test]
fn a_small_hour_reads_each_owner_summary_only_once_per_level() {
    // Goal: a whole column that fits in one merge needs no separate validation pass.
    // Method: count the last group's summary bytes, beyond the first read.
    use crate::minute::ids;
    let summary = ids::group_summary(ids::TEN_SECONDS, 9);
    assert_eq!(hour_column_reads(400, summary), 2);
}

fn hour_column_minute(programs: u32) -> Vec<u8> {
    minute_file_of((1, HOUR * 60), 0..60, |second| {
        (0..programs)
            .map(|program| {
                let value = i64::from(program) * i64::try_from(second).unwrap();
                let mut process = tool(program, value, value);
                if program == programs - 1 && second == 59 {
                    process
                        .usage
                        .withhold(crate::second::THREADS, Absence::Refused);
                }
                process
            })
            .collect()
    })
}

fn counted_column(minute: &[u8], id: u64) -> (CountingSource<'_>, u64) {
    let mut file = crate::column::ColumnFile::new();
    file.read(minute, crate::minute::MINUTE_MAGIC).unwrap();
    let column = file.entry(id).unwrap();
    let start = u64::from(column.offset);
    let length = u64::from(column.stored_bytes);
    assert!(start >= u64::try_from(crate::bounds::FIRST_READ_BYTES).unwrap());
    let source = CountingSource {
        bytes: minute,
        counted: vec![(start, start + length)],
        read: std::cell::Cell::new(0),
    };
    (source, length)
}

fn hour_column_reads(programs: u32, id: u64) -> u64 {
    let minute = hour_column_minute(programs);
    let (source, length) = counted_column(&minute, id);

    let mut bytes = Vec::new();
    let losses = HourBuilder::hour()
        .build(
            &[&source],
            PeriodName {
                start: HOUR,
                stamp: 99,
            },
            &mut bytes,
        )
        .unwrap();

    assert_eq!(losses, LeftOut::default());
    assert_eq!(source.read.get() % length, 0);
    source.read.get() / length
}

#[test]
fn an_hour_keeps_more_members_of_one_span_than_fit_in_a_short_count() {
    // Goal: a single App can have more than 65,535 measured members in ten seconds.
    // Method: seal eight seconds with 8,192 processes of the same program in each.
    let minute = minute_file_of((1, HOUR * 60), 0..8, |_| {
        (1..=8_192)
            .map(|pid| {
                let mut process = tool(1, 1, 1);
                process.identity.pid = pid;
                process.identity.unique_id = u64::try_from(pid).unwrap();
                process
            })
            .collect()
    });

    let (built, losses) = hour_built(HOUR, &[minute]);
    let mut hour = PeriodFile::read(built.as_slice(), Period::Hour).unwrap();
    let apps = hour
        .owner_summaries(built.as_slice(), Level::TenSeconds, (1, false))
        .unwrap();

    assert_eq!(losses, LeftOut::default());
    assert_eq!(apps[0][0].unwrap().evidence.measured, 65_536);
}

#[test]
fn a_bad_last_byte_keeps_the_whole_column_out_of_both_levels() {
    // Goal: no prefix of a failed column reaches either level or spoils another input.
    // Method: damage one group summary after its last valid row and repair its checksum.
    // Compare the hour with the same build missing just that column.
    use crate::minute::{MINUTE_MAGIC, ids};
    let good = minute_file((1, HOUR, 1), 0..30, 2, 0);
    let other = minute_file((2, HOUR, 1), 30..60, 2, 0);
    let mut input = columns_of(&other, MINUTE_MAGIC);
    let id = ids::group_summary(ids::TEN_SECONDS, 0);
    input
        .0
        .iter_mut()
        .find(|column| column.id == id)
        .unwrap()
        .bytes
        .push(1);
    let damaged = columns_written(&input, MINUTE_MAGIC).unwrap();
    input.0.retain(|column| column.id != id);
    let missing = columns_written(&input, MINUTE_MAGIC).unwrap();

    let (built, losses) = hour_built(HOUR, &[good.clone(), damaged]);
    let (expected, _) = hour_built(HOUR, &[good, missing]);

    assert_eq!(losses.columns, 1);
    assert_eq!(built, expected);
}

#[test]
fn a_day_reads_each_hour_s_frames_once_to_check_them_and_once_for_each_level_it_merges() {
    // Goal: a day of more Apps than it merges at once reads the frames of each hour once to
    // check them and once for each of its levels, rather than twice for each chunk of Apps at
    // each level, which took a day of 4,100 Apps 64 s of CPU.
    // Method: build a day from two hours of four chunks of tools each, through sources that
    // count the bytes read within the frames of the hours' level a day merges.
    let owners = u32::try_from(4 * super::CHUNK_OWNERS).unwrap();
    let hours: Vec<Vec<u8>> = (0..2)
        .map(|hour| {
            let minute = minute_file_of((1, (HOUR + hour) * 60), 0..1, |_| {
                (0..owners).map(|program| tool(program, 1, 1)).collect()
            });
            hour_built(HOUR + hour, &[minute]).0
        })
        .collect();
    let sources: Vec<CountingSource<'_>> = hours
        .iter()
        .map(|bytes| CountingSource {
            bytes,
            counted: merged_frames(bytes),
            read: std::cell::Cell::new(0),
        })
        .collect();
    let sources: Vec<&CountingSource<'_>> = sources.iter().collect();
    let mut bytes = Vec::new();

    DayBuilder::day()
        .build(
            &sources,
            PeriodName {
                start: DAY,
                stamp: 199,
            },
            &mut bytes,
        )
        .unwrap();

    let reads = 1 + u64::try_from(Period::Day.levels().len()).unwrap();
    for source in sources {
        let frames: u64 = source.counted.iter().map(|(start, end)| end - start).sum();
        assert!(
            source.read.get() <= reads * frames,
            "{} bytes read of {frames}",
            source.read.get()
        );
    }
}

/// The places in hour file `bytes` of the frames of the level a day merges, each a start and an
/// end.
fn merged_frames(bytes: &[u8]) -> Vec<(u64, u64)> {
    let mut file = crate::column::ColumnFile::new();
    file.read(bytes, Period::Hour.magic()).unwrap();
    let level = Period::Day.input_level();
    let ids: Vec<u64> = [false, true]
        .into_iter()
        .flat_map(|groups| {
            (0..crate::summary::MEASURES.len())
                .map(move |measure| ids::owner(level, groups, measure, Part::Frames))
        })
        .collect();
    let counted: Vec<(u64, u64)> = file
        .entries()
        .iter()
        .filter(|entry| ids.contains(&entry.id))
        .map(|entry| {
            let start = u64::from(entry.offset);
            (start, start + u64::from(entry.stored_bytes))
        })
        .collect();
    assert_eq!(counted.len(), ids.len());
    counted
}

mod when_the_hour_names_more_apps_than_it_keeps {
    use super::*;

    /// A minute of 4,200 tools, tool `n` spending 4,200 less `n` ms of CPU with `n` MB
    /// resident, so the first tools lead CPU and the last lead memory.
    fn crowded_minute() -> Vec<u8> {
        minute_file_of((1, HOUR * 60), 0..2, |_| {
            (0..4_200)
                .map(|program| tool(program, 4_200 - i64::from(program), i64::from(program)))
                .collect()
        })
    }

    #[test]
    fn it_keeps_the_top_of_each_measure_and_counts_the_rest() {
        // Goal: an hour that names more Apps than it may keep keeps the top 1,024 of each
        // ranked measure, so an App among the top by memory stays though its CPU is low.
        // Method: build an hour of a minute of 4,200 tools and look for the leaders of CPU and
        // of memory and for one that leads neither.
        let (bytes, left_out) = hour_built(HOUR, &[crowded_minute()]);

        let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
        let apps: Vec<Vec<u8>> = hour
            .apps(bytes.as_slice())
            .unwrap()
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        let kept = |name: &str| apps.iter().any(|key| key == name.as_bytes());
        assert_eq!(apps.len(), 2_048);
        assert_eq!(left_out.apps, 4_200 - 2_048);
        assert_eq!(left_out.groups, 4_200 - 2_048);
        assert!(kept("tool-00000"));
        assert!(kept("tool-01023"));
        assert!(!kept("tool-01024"));
        assert!(!kept("tool-03175"));
        assert!(kept("tool-03176"));
        assert!(kept("tool-04199"));
    }

    /// A minute of 4,200 bundles of two executables each. The first 1,024 bundles spend
    /// 1,200 ms of CPU a second, 600 ms in each executable, and every other bundle 1,000 ms,
    /// all in executable `a`, so the leading process groups are of bundles the cut leaves out.
    fn bundled_minute() -> Vec<u8> {
        minute_file_of((1, HOUR * 60), 0..2, |_| {
            (0..4_200_u32)
                .flat_map(|bundle| {
                    let (a, b) = if bundle < 1_024 {
                        (600, 600)
                    } else {
                        (1_000, 0)
                    };
                    [
                        tool(BUNDLED + 2 * bundle, a, 0),
                        tool(BUNDLED + 2 * bundle + 1, b, 0),
                    ]
                })
                .collect()
        })
    }

    #[test]
    fn its_process_groups_are_those_of_the_apps_it_keeps() {
        // Goal: a process group whose App the cut left out goes with its App, though it leads
        // the groups, so every group names an App of the file.
        // Method: build an hour of 4,200 bundles whose leading groups belong to bundles the cut
        // leaves out, and read its Apps and groups.
        let (bytes, left_out) = hour_built(HOUR, &[bundled_minute()]);

        let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
        let apps = hour.apps(bytes.as_slice()).unwrap();
        let groups = hour.groups(bytes.as_slice()).unwrap();
        assert_eq!(apps.len(), 1_024);
        assert_eq!(groups.len(), 2 * 1_024);
        assert_eq!(left_out.groups, 8_400 - 2 * 1_024);
        assert_eq!(apps[1_023].1, b"/Applications/App-1023.app");
    }
}

#[test]
fn an_hour_naming_more_keys_than_the_union_holds_keeps_what_fits_and_counts_the_rest() {
    // Goal: a build whose minute files name more Apps than its union holds still writes its
    // file, and counts every App it left out, past the union or past the cut.
    // Method: build an hour of three minute files of 12,000 tools each, 36,000 in all, every
    // tool alike, so each measure's top is its first 1,024.
    let (bytes, left_out) = hour_built(HOUR, &minutes_past_the_union());

    let hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    assert_eq!(hour.header.apps, OWNERS_TOP);
    assert_eq!(left_out.apps, 36_000 - u64::try_from(OWNERS_TOP).unwrap());
}

/// Three minute files of `HOUR` of 12,000 tools each, 36,000 in all, every tool alike, which pass
/// the bound of an hour's union and of its file.
fn minutes_past_the_union() -> Vec<Vec<u8>> {
    (0..3_u32)
        .map(|minute| {
            minute_file_of((1, HOUR * 60 + u64::from(minute)), 0..1, |_| {
                (0..12_000)
                    .map(|tool_index| tool(minute * 12_000 + tool_index, 1, 1))
                    .collect()
            })
        })
        .collect()
}

#[test]
fn building_an_hour_past_the_union_s_bound_allocates_nothing() {
    // Goal: a build that passes its bounds allocates nothing either, so no room sized below its
    // bound grows on a crowded hour (coding-style.md, Memory; review T4).
    // Method: make the builder and an output with room for the file, then count the allocator's
    // calls over a build of minute files of 36,000 tools, which pass the union and the cut.
    let minutes = minutes_past_the_union();
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut builder = HourBuilder::hour();
    let mut bytes = Vec::with_capacity(64 << 20);

    let calls = allocator_calls_in(|| {
        builder
            .build(
                &sources,
                PeriodName {
                    start: HOUR,
                    stamp: 99,
                },
                &mut bytes,
            )
            .unwrap();
    });

    assert_eq!(calls, 0);
}

#[test]
fn building_a_day_past_its_file_s_bound_allocates_nothing() {
    // Goal: a day that names more Apps than its file keeps allocates nothing either, so no room
    // sized below its bound grows on a crowded day (coding-style.md, Memory; review T4).
    // Method: make the builder and an output with room for the file, then count the allocator's
    // calls over a build of two hours of OWNERS_MAX tools of their own each.
    let owners = u32::try_from(OWNERS_MAX).unwrap();
    let hours: Vec<Vec<u8>> = (0..2_u32)
        .map(|hour| {
            let start = HOUR + u64::from(hour);
            let minute = minute_file_of((1, start * 60), 0..1, |_| {
                (0..owners)
                    .map(|program| tool(hour * owners + program, 1, 1))
                    .collect()
            });
            hour_built(start, &[minute]).0
        })
        .collect();
    let sources: Vec<&[u8]> = hours.iter().map(Vec::as_slice).collect();
    let mut builder = DayBuilder::day();
    let mut bytes = Vec::with_capacity(64 << 20);

    let calls = allocator_calls_in(|| {
        builder
            .build(
                &sources,
                PeriodName {
                    start: DAY,
                    stamp: 199,
                },
                &mut bytes,
            )
            .unwrap();
    });

    let day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    assert_eq!(calls, 0);
    assert_eq!(day.header.apps, OWNERS_TOP);
}

#[test]
fn an_hour_past_the_union_s_bound_is_the_same_whatever_order_its_minutes_come_in() {
    // Goal: which Apps an hour past the union's bound keeps follows from its minutes and not
    // from the order the caller lists them in, so a rebuild writes the same file (review SP14).
    // A minute file names at most 16,384 programs, so the union's 32,768 takes three to pass.
    // Method: build an hour of three minute files of 13,000 tools each, 39,000 in all, the
    // third's last tool busier than any other, in their order and reversed, and compare.
    let mut minutes: Vec<Vec<u8>> = (0..3_u32)
        .map(|minute| {
            minute_file_of((1, HOUR * 60 + u64::from(minute)), 0..1, |_| {
                (0..13_000)
                    .map(|tool_index| {
                        let busy = minute == 2 && tool_index == 12_999;
                        tool(
                            minute * 13_000 + tool_index,
                            if busy { 1_000 } else { 1 },
                            1,
                        )
                    })
                    .collect()
            })
        })
        .collect();
    let (in_order, _) = hour_built(HOUR, &minutes);
    minutes.reverse();

    let (reversed, _) = hour_built(HOUR, &minutes);

    assert!(in_order == reversed, "the two orders built different files");
}

#[test]
fn an_hour_keeps_as_many_apps_as_a_period_holds() {
    // Goal: an hour of as many Apps as a period keeps builds and reads back whole, so its
    // ranking, two values a ten-second span for each App, stays within a column's bound
    // (review A1).
    // Method: seal a minute of one second of OWNERS_MAX tools of their own, build the hour, and
    // read every App's CPU at ten seconds.
    let owners = u32::try_from(OWNERS_MAX).unwrap();
    let minute = minute_file_of((1, HOUR * 60), 0..1, |_| {
        (0..owners).map(|program| tool(program, 1, 1)).collect()
    });

    let (bytes, left_out) = hour_built(HOUR, &[minute]);

    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let ranks = hour
        .ranks(bytes.as_slice(), Level::TenSeconds, (0, false))
        .unwrap();
    assert_eq!(left_out, LeftOut::default());
    assert_eq!(
        ranks.len(),
        OWNERS_MAX * Period::Hour.spans(Level::TenSeconds)
    );
}

/// Builds at the format's bounds, which run optimized in CI's capacity job.
#[cfg(feature = "capacity")]
mod capacity {
    use super::*;

    #[test]
    fn an_hour_keeps_as_many_apps_as_a_period_holds_in_every_span() {
        // Goal: an hour of as many Apps as a period keeps, each with a member in every
        // ten-second span, builds and reads back whole, so neither its ranking nor its frames,
        // each row at its largest, passes a bound (review A1).
        // Method: seal 60 minutes of one second in each ten-second span, each second of
        // OWNERS_MAX tools of their own, build the hour, and read every App's CPU at ten
        // seconds.
        let owners = u32::try_from(OWNERS_MAX).unwrap();
        let minutes: Vec<Vec<u8>> = (0..60)
            .map(|minute| {
                minute_file_of((1, HOUR * 60 + minute), (0..60).step_by(10), |_| {
                    (0..owners).map(|program| tool(program, 1, 1)).collect()
                })
            })
            .collect();

        let (bytes, left_out) = hour_built(HOUR, &minutes);

        let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
        let summaries = hour
            .owner_summaries(bytes.as_slice(), Level::TenSeconds, (0, false))
            .unwrap();
        assert_eq!(left_out, LeftOut::default());
        assert_eq!(summaries.len(), OWNERS_MAX);
        assert!(
            summaries
                .iter()
                .all(|spans| spans.iter().all(Option::is_some))
        );
    }
}

#[test]
fn a_minute_the_disk_cannot_read_fails_the_build_rather_than_leaving_it_out() {
    // Goal: an hour is never built without a minute the disk failed to read, since the minute
    // may be whole and a later seal builds the hour with it (review ST6).
    // Method: build an hour of a minute whose reads fail past its header and one that reads.
    use crate::test_files::FailingSource;
    let minutes = minutes(HOUR);
    let sources = [
        FailingSource {
            bytes: &minutes[0],
            fails_from: u64::MAX,
        },
        FailingSource {
            bytes: &minutes[2],
            fails_from: 64,
        },
    ];
    let sources: Vec<&FailingSource<'_>> = sources.iter().collect();
    let mut bytes = Vec::new();

    let built = HourBuilder::hour().build(
        &sources,
        PeriodName {
            start: HOUR,
            stamp: 99,
        },
        &mut bytes,
    );

    assert_eq!(
        built.map_err(|error| error.kind()),
        Err(std::io::ErrorKind::Other)
    );
}

#[test]
fn the_process_groups_of_apps_past_the_union_s_names_are_left_out_and_counted() {
    // Goal: an hour whose Apps' names pass the union's bytes builds, leaves out the Apps past it
    // and their process groups, counts both, and names an App of the file in every group
    // (review SP3).
    // Method: build an hour of two minutes of 600 Apps each, whose bundle paths take about 4 KB,
    // and read its groups back.
    let minutes: Vec<Vec<u8>> = (0..2)
        .map(|minute| {
            minute_file_of((1, HOUR * 60 + minute), 0..1, |_| {
                (0..600)
                    .map(|bundle| tool(LONG_BUNDLED + minute_u32(minute) * 600 + bundle, 1, 1))
                    .collect()
            })
        })
        .collect();

    let (bytes, left_out) = hour_built(HOUR, &minutes);

    let mut hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let groups = hour.groups(bytes.as_slice()).unwrap();
    assert!(left_out.apps > 0);
    assert_eq!(left_out.groups, left_out.apps);
    assert_eq!(groups.len(), hour.header.apps);
}

fn minute_u32(minute: u64) -> u32 {
    u32::try_from(minute).unwrap()
}

#[test]
fn a_copy_of_a_minute_file_counts_once() {
    // Goal: a minute file and a copy of it, under whatever name, add their readings to the hour
    // once (review SP5).
    // Method: build an hour from minute 5 twice and compare it with the hour of minute 5 once.
    let minute = minute_file((1, HOUR, 5), 0..60, 2, 0);
    let (once, _) = hour_built(HOUR, std::slice::from_ref(&minute));

    let (twice, left_out) = hour_built(HOUR, &[minute.clone(), minute]);

    let mut once = PeriodFile::read(once.as_slice(), Period::Hour).unwrap();
    let mut twice_file = PeriodFile::read(twice.as_slice(), Period::Hour).unwrap();
    let cpu = |file: &mut PeriodFile, bytes: &[u8]| {
        file.owner_summaries(bytes, Level::Minute, (0, false))
            .unwrap()[0][5]
            .unwrap()
            .sum
    };
    assert_eq!(left_out.inputs, 1);
    assert_eq!(
        twice_file.header.totals(Period::Hour, Level::Minute)[5].seconds,
        60
    );
    let once_bytes = hour_built(HOUR, &[minute_file((1, HOUR, 5), 0..60, 2, 0)]).0;
    assert_eq!(cpu(&mut twice_file, &twice), cpu(&mut once, &once_bytes));
}

#[test]
fn a_day_drops_the_runs_of_an_hour_file_it_replaced() {
    // Goal: a day built from two files of one hour names only the runs of the newer file it
    // keeps, so stale runs neither count nor take the run table's room (review SP4).
    // Method: build hour 3 from run 1 at stamp 100 and again from run 2 at stamp 200, build the
    // day from both, and read its run table.
    let hour_of_run = |run: u8, stamp: u64| {
        let minute = minute_file((run, HOUR + 3, 0), 0..60, 1, 0);
        let mut bytes = Vec::new();
        HourBuilder::hour()
            .build(
                &[minute.as_slice()],
                PeriodName {
                    start: HOUR + 3,
                    stamp,
                },
                &mut bytes,
            )
            .unwrap();
        bytes
    };
    let (older, newer) = (hour_of_run(1, 100), hour_of_run(2, 200));

    let (bytes, left_out) = day_built(&[older, newer]);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    assert_eq!(left_out.inputs, 1);
    assert_eq!(day.runs(bytes.as_slice()).unwrap(), [[2; 16]]);
}

#[test]
fn a_day_keeps_the_older_file_of_an_hour_whose_newer_file_s_runs_do_not_read() {
    // Goal: a newer hour file whose run table fails its checks never pushes out a whole older
    // file of the same hour, so a damaged rebuild costs the day nothing (review ST14).
    // Method: build hour 3 from run 1 at stamp 100 and again from run 2 at stamp 200, damage
    // the newer file's run table, build the day from both, and read its runs and hour 3.
    let hour_of_run = |run: u8, stamp: u64| {
        let minute = minute_file((run, HOUR + 3, 0), 0..60, 1, 0);
        let mut bytes = Vec::new();
        HourBuilder::hour()
            .build(
                &[minute.as_slice()],
                PeriodName {
                    start: HOUR + 3,
                    stamp,
                },
                &mut bytes,
            )
            .unwrap();
        bytes
    };
    let older = hour_of_run(1, 100);
    let (mut columns, fields) = columns_of(&hour_of_run(2, 200), Period::Hour.magic());
    let runs = columns
        .iter_mut()
        .find(|column| column.id == ids::RUNS)
        .unwrap();
    runs.bytes.truncate(8);
    let newer = columns_written(&(columns, fields), Period::Hour.magic()).unwrap();

    let (bytes, left_out) = day_built(&[newer, older]);

    let mut day = PeriodFile::read(bytes.as_slice(), Period::Day).unwrap();
    let totals = day.header.totals(Period::Day, Level::Hour)[3];
    assert_eq!(left_out.inputs, 1);
    assert_eq!(day.runs(bytes.as_slice()).unwrap(), [[1; 16]]);
    assert_eq!(totals.seconds, 60);
}
