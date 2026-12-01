use std::sync::LazyLock;

use model::programs::Program;

use super::{HourFile, Resolution, hour_build};
use crate::apps::KeyKind;
use crate::minute::MinuteEncoder;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Series,
    Tick, USER_NS, Usage,
};
use crate::summary::Name;

const HOUR: u64 = 483_000;
const CPU_USER: Series = Series {
    reading: 30,
    instance: 0,
};

static NAMES: LazyLock<Vec<String>> =
    LazyLock::new(|| (0..4).map(|entry| format!("tool-{entry}")).collect());

fn programs(entry: u32) -> Program<'static> {
    Program {
        executable_name: NAMES[usize::try_from(entry).unwrap()].as_bytes(),
        app_path: None,
    }
}

/// The minute file of run `run`'s seconds `seconds` of minute `minute` of the hour. Each second
/// has `tools` tools of a millisecond of CPU each, and tool 0 spends `spike` ms at second 45.
fn minute_file(
    run: u8,
    minute: u64,
    seconds: std::ops::Range<u64>,
    tools: u64,
    spike: i64,
) -> Vec<u8> {
    let wall_minute = HOUR * 60 + minute;
    let header = OpenHeader {
        run: [run; 16],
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
        let extra = if offset == 45 { spike } else { 0 };
        second.machine.push(MachineValue {
            series: CPU_USER,
            value: 10 + extra,
        });
        for tool in 0..tools {
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = 1_000_000 + if tool == 0 { extra * 1_000_000 } else { 0 };
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 10,
                    unique_id: tool,
                    pid_version: 0,
                },
                program: u32::try_from(tool).unwrap(),
                usage: Usage::read(values),
                attribution: Attribution::App,
            });
        }
        writer.append(&second, programs, &mut open).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, 7, &mut sealed).unwrap();
    sealed
}

/// Run 1 reads 13:04:00 to 13:04:29 with two tools, run 2 reads 13:04:30 to 13:04:59 with
/// tool 0 alone, spiking at second 45, and run 1 reads 13:05 whole.
fn minutes() -> Vec<Vec<u8>> {
    vec![
        minute_file(1, 4, 0..30, 2, 0),
        minute_file(2, 4, 30..60, 1, 50),
        minute_file(1, 5, 0..60, 2, 0),
    ]
}

fn built(minutes: &[Vec<u8>]) -> Vec<u8> {
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut hour = Vec::new();
    hour_build(&sources, HOUR, 99, &mut hour).unwrap();
    hour
}

#[test]
fn two_runs_in_one_wall_minute_merge_into_its_summaries() {
    // Goal: an hour's minute summary covers every run that read the minute: its sums add, its
    // highest names the run and second that read it, and an App one run did not see takes the
    // other run's sums with the whole minute's time beneath them.
    // Method: build an hour from two runs that split 13:04, the second without tool 1 and with
    // tool 0 spiking at second 45, and read minute 4 back.
    let bytes = built(&minutes());
    let mut hour = HourFile::read(bytes.as_slice()).unwrap();

    let runs = hour.runs(bytes.as_slice()).unwrap();
    let apps = hour.apps(bytes.as_slice(), Resolution::Minute).unwrap();
    let owners = hour
        .owner_summaries(
            bytes.as_slice(),
            Resolution::Minute,
            (0, false),
            apps.len(),
            runs.len(),
        )
        .unwrap();

    let tool = |name: &[u8]| {
        apps.iter()
            .position(|(kind, key)| *kind == KeyKind::Executable && key == name)
            .unwrap()
    };
    let zero = owners[tool(b"tool-0")][4].unwrap();
    let one = owners[tool(b"tool-1")][4].unwrap();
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
    assert_eq!(hour.minutes[4].seconds, 60);
    assert_eq!(hour.minutes[4].elapsed_ns, 60 * 1_000_000_000);
}

#[test]
fn a_whole_mac_series_keeps_its_hour_s_highest_and_its_run() {
    // Goal: an hour's ten-second summary of a whole-Mac series keeps the exact highest and
    // names its second and run, so a hold reaches it.
    // Method: build the hour and read CPU 0's span holding second 13:04:45.
    let bytes = built(&minutes());
    let mut hour = HourFile::read(bytes.as_slice()).unwrap();

    let summaries = hour
        .machine_summaries(
            bytes.as_slice(),
            Resolution::TenSeconds,
            CPU_USER.reading,
            2,
        )
        .unwrap();

    let high = summaries[0].1[4 * 6 + 4].high.unwrap();
    assert_eq!(high.reading.value, 60);
    assert_eq!(high.name.run, 1);
    assert_eq!(high.name.offset, 4 * 60 + 45);
    assert!(summaries[0].1[3 * 6].high.is_none());
}

#[test]
fn the_order_of_the_minute_files_changes_nothing() {
    // Goal: an hour's file is the same whichever order the seal lists its minute files in, so a
    // rebuild after a recovered minute gives the same summaries.
    // Method: build the hour from its minute files in two orders and compare the bytes.
    let mut minutes = minutes();
    let forward = built(&minutes);
    minutes.reverse();

    assert_eq!(built(&minutes), forward);
}

#[test]
fn a_minute_file_of_another_hour_is_left_out_and_counted() {
    // Goal: a build never mixes another hour's readings into this one, and says so.
    // Method: add a minute file of the next hour to the build.
    let mut minutes = minutes();
    minutes.push(minute_file(1, 60, 0..10, 1, 0));
    let bytes = built(&minutes);

    let hour = HourFile::read(bytes.as_slice()).unwrap();

    assert_eq!(hour.left_out.minutes, 1);
}
