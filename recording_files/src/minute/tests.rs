use std::cell::Cell;
use std::sync::LazyLock;

use model::programs::Program;

use super::{MinuteEncoder, MinuteFile, SPANS, minute_offset};
use crate::allocator_count::allocator_calls_in;
use crate::bounds::FIRST_READ_BYTES;
use crate::facts::facts_decode;
use crate::lines::{Line, SecondReadings, line_each, line_value};
use crate::machine::{Kind, code};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::second::{
    Absence, Attribution, EventKind, Label, MachineValue, PROCESS_READINGS, PROGRAM_UNREAD,
    ProcessIdentity, ProgramUnavailable, RESIDENT_BYTES, Second, SecondCoalition, SecondEvent,
    SecondProcess, Series, THREADS, Tick, USER_NS, Usage,
};
use crate::summary::{AppSecond, MEASURES, Name, Named, Reading, SeriesSummary, Summarized};
use crate::test_files::{FACTS_TWO_LEVELS, ReadsCounted, columns_of, span_summary};

mod network;

/// The thread count, as an index into `MEASURES`.
const THREADS_MEASURE: usize = 9;
const MINUTE: u64 = 29_000_000;
const MINUTE_NS: u64 = MINUTE * 60_000_000_000;
const CPU_USER: Series = Series {
    reading: 30,
    instance: 3,
};

static NAMES: LazyLock<Vec<String>> =
    LazyLock::new(|| (0..64).map(|entry| format!("tool-{entry}")).collect());

/// Entries 0 to 9 are tools of their own, and entries from 10 Brave's executables.
fn programs(entry: u32) -> Program<'static> {
    let brave = b"/Applications/Brave Browser.app".as_slice();
    Program {
        executable_name: NAMES[usize::try_from(entry % 12).unwrap()].as_bytes(),
        app_path: (entry >= 10).then_some(brave),
    }
}

/// A second at `offset`, of `processes` processes in order of their ids, each spending
/// `offset` ms of CPU times its id, with whole-Mac readings, a coalition and, at the
/// tenth second, an event.
fn second_at(second: &mut Second, offset: u64, processes: u64) {
    second.clear();
    second.tick = Tick {
        tick: 40 + offset,
        wall_ns: MINUTE_NS + offset * 1_000_000_000 + 250_000_000,
        continuous_ns: 9_000 + offset,
        awake_ns: 8_000 + offset,
        elapsed_ns: (offset > 0).then_some(1_000_000_000),
        sources: 1,
    };
    second.label_text.extend_from_slice(b"cpu3");
    second.labels.push(Label {
        series: CPU_USER,
        number: 0,
        text: 0..4,
    });
    let spike = if offset == 13 { 900 } else { 0 };
    second.machine.push(MachineValue {
        series: CPU_USER,
        value: i64::try_from(offset).unwrap() + spike,
    });
    for index in 0..processes {
        let unique_id = index + 1;
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = i64::try_from(offset * 1_000_000 * unique_id).unwrap();
        values[RESIDENT_BYTES] =
            i64::try_from(unique_id << 20).unwrap() + i64::try_from(offset).unwrap();
        values[THREADS] = 3;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: i32::try_from(index).unwrap() + 100,
                unique_id,
                pid_version: 2,
                start_awake_ns: 7_000_000_000 + index,
            },
            program: u32::try_from(index % 14).unwrap(),
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
    }
    second.coalitions.push(SecondCoalition {
        coalition: 5,
        program: PROGRAM_UNREAD,
        usage: Usage::read(
            [0, 0, offset * 7, 0, 0, 0, 0, 0, 0].map(|value| i64::try_from(value).unwrap()),
        ),
    });
    if offset == 10 {
        second.events.push(SecondEvent {
            exit: None,
            number: 3,
            kind: EventKind::Start { coalition: 5 },
            identity: second.processes[0].identity,
            program: 0,
        });
    }
}

/// The open file of a minute of `seconds` seconds, read back as a seal reads it. Process 2 has
/// its CPU withheld at second 5, and its App takes none of its changes at second 6, across an
/// exec.
fn open_minute(seconds: u64, processes: u64) -> DecodedFile {
    open_minute_of_series(seconds, processes, 0)
}

/// `open_minute`, with each second also holding `series` more whole-Mac series of CPU 3's
/// reading, at instances 4 on.
fn open_minute_of_series(seconds: u64, processes: u64, series: u32) -> DecodedFile {
    open_minute_with(seconds, processes, |_offset, second| {
        for instance in 4..4 + series {
            second.machine.push(MachineValue {
                series: Series {
                    reading: CPU_USER.reading,
                    instance,
                },
                value: i64::from(instance),
            });
        }
    })
}

/// `open_minute`, with `edit` changing each second at its offset before it is appended.
fn open_minute_with(seconds: u64, processes: u64, edit: impl Fn(u64, &mut Second)) -> DecodedFile {
    open_minute_programs(seconds, processes, programs, edit)
}

static APP_NAMES: LazyLock<Vec<String>> =
    LazyLock::new(|| (0..2_000).map(|entry| format!("app-{entry}")).collect());

/// Entry `n` is an App of its own, `app-n`.
fn app_programs(entry: u32) -> Program<'static> {
    Program {
        executable_name: APP_NAMES[usize::try_from(entry).unwrap()].as_bytes(),
        app_path: None,
    }
}

/// `open_minute` of `apps` processes, each running a program of its own, so the minute names as
/// many Apps and process groups.
fn open_minute_of_apps(apps: u64) -> DecodedFile {
    open_minute_programs(12, apps, app_programs, |_offset, second| {
        for (entry, process) in (0_u32..).zip(second.processes.iter_mut()) {
            process.program = entry;
        }
    })
}

/// `open_minute_with`, its programs named by `programs_of`.
fn open_minute_programs(
    seconds: u64,
    processes: u64,
    programs_of: fn(u32) -> Program<'static>,
    edit: impl Fn(u64, &mut Second),
) -> DecodedFile {
    let bytes = open_minute_bytes(seconds, processes, programs_of, edit);
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(bytes.as_slice(), &mut file);
    file
}

/// The bytes of the open file `open_minute_programs` reads back.
fn open_minute_bytes(
    seconds: u64,
    processes: u64,
    programs_of: fn(u32) -> Program<'static>,
    edit: impl Fn(u64, &mut Second),
) -> Vec<u8> {
    let mut writer = OpenFileWriter::new();
    let mut second = Second::new();
    let mut bytes = Vec::new();
    let header = OpenHeader {
        run: [9; 16],
        part: 4,
        wall_minute: MINUTE,
        boot: 77,
        retention_offset_ns: 12,
        facts: &FACTS_TWO_LEVELS,
    };
    writer.begin(&header, &mut bytes).unwrap();
    for offset in 0..seconds {
        second_at(&mut second, offset, processes);
        if offset == 5 {
            second.processes[2]
                .usage
                .withhold(USER_NS, Absence::Refused);
        }
        if offset == 6 {
            second.processes[2].attribution = Attribution::WithheldAcrossExec;
        }
        edit(offset, &mut second);
        writer.append(&second, programs_of, &mut bytes).unwrap();
    }
    bytes
}

fn sealed(file: &DecodedFile) -> Vec<u8> {
    let mut bytes = Vec::new();
    MinuteEncoder::new()
        .encode(file, 1_234, &mut bytes)
        .unwrap();
    bytes
}

/// `open_minute(seconds, processes)` with `coalitions` more coalitions in each second, each with
/// readings of its own.
fn open_minute_of_coalitions(seconds: u64, processes: u64, coalitions: u64) -> DecodedFile {
    open_minute_with(seconds, processes, move |offset, second| {
        for coalition in 0..coalitions {
            second.coalitions.push(SecondCoalition {
                coalition: 100 + coalition,
                program: PROGRAM_UNREAD,
                usage: Usage::read(
                    [offset, coalition, offset * coalition, 0, 1, 2, 3, 4, 5]
                        .map(|value| i64::try_from(value).unwrap()),
                ),
            });
        }
    })
}

macro_rules! reads_back_cases {
    ($($name:ident: $open:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a seal loses nothing: every second, reading, absence, attribution,
                // identity and event of the open file reads back from the minute file, however
                // many passes its staging takes.
                // Method: seal the minute and compare the whole minute read back with the open
                // file read back.
                let open: DecodedFile = $open;
                let bytes = sealed(&open);
                let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
                let mut read = DecodedFile::new();

                minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

                assert_eq!(read.tables.ticks, open.tables.ticks);
                assert_eq!(read.seconds, open.seconds);
                assert_eq!(read.process_rows, open.process_rows);
                assert_eq!(read.coalition_rows, open.coalition_rows);
                assert_eq!(read.machine, open.machine);
                assert_eq!(read.events, open.events);
                assert_eq!(read.tables.processes, open.tables.processes);
                assert_eq!(read.tables.programs, open.tables.programs);
                assert_eq!(read.tables.program_text, open.tables.program_text);
                assert_eq!(read.tables.labels, open.tables.labels);
                assert_eq!(read.tables.label_text, open.tables.label_text);
                assert_eq!(read.tables.coalitions, open.tables.coalitions);
                assert_eq!(
                    (
                        read.tables.run,
                        read.tables.part,
                        read.tables.wall_minute,
                        read.tables.boot,
                        read.tables.retention_offset_ns,
                        read.tables.facts.as_slice()
                    ),
                    ([9; 16], 4, MINUTE, 77, 12, FACTS_TWO_LEVELS.as_slice())
                );
                assert_eq!(minute.header.stamp, 1_234);
            }
        )*
    };
}

reads_back_cases! {
    keeps_both_ticks_when_the_wall_clock_moves_back_within_a_second:
        open_minute_with(2, 1, |offset, second| {
            second.tick.wall_ns = MINUTE_NS + if offset == 0 { 900_000_000 } else { 100_000_000 };
        });
    a_sealed_minute_of_twelve_processes_reads_back_as_its_open_file_held_it: open_minute(60, 12);
    keeps_the_program_found_after_a_failed_lookup_when_sealing:
        open_minute_with(2, 1, |offset, second| {
            if offset == 0 {
                second.processes[0].program = PROGRAM_UNREAD;
                second.processes[0].attribution =
                    Attribution::ProgramUnread(ProgramUnavailable::Gone);
            }
        });
    a_sealed_minute_staged_in_several_passes_reads_back_as_its_open_file_held_it:
        open_minute(60, 2_000);
    a_sealed_minute_of_more_coalitions_than_processes_reads_back_as_its_open_file_held_it:
        open_minute_of_coalitions(60, 400, 700);
    a_sealed_minute_of_coalitions_with_programs_reads_back_as_its_open_file_held_it:
        open_minute_with(12, 3, |offset, second| {
            second.coalitions[0].program = if offset % 3 == 0 { PROGRAM_UNREAD } else { 13 };
        });
    a_sealed_minute_whose_apps_seconds_take_several_passes_reads_back_as_its_open_file_held_it:
        open_minute_of_many_apps();
    a_sealed_minute_of_every_whole_mac_reading_reads_back_as_its_open_file_held_it:
        open_minute_of_lines();
}

#[test]
fn a_minute_whose_coalitions_name_no_program_holds_no_column_of_them() {
    // Goal: the recorder writes a minute without a named coalition as earlier builds did, so
    // the reader that takes their files, which lack the column, is the one its own files use.
    // Method: seal a minute whose coalition names no program and one whose coalition does with
    // one encoder, then the first again, and look for the column in each.
    let unnamed = open_minute(2, 3);
    let named = open_minute_with(2, 3, |_offset, second| second.coalitions[0].program = 1);
    let mut encoder = MinuteEncoder::new();
    let mut holds = |open: &DecodedFile| {
        let mut bytes = Vec::new();
        encoder.encode(open, 1_234, &mut bytes).unwrap();
        let (columns, _) = columns_of(&bytes, super::MINUTE_MAGIC);
        columns
            .iter()
            .any(|column| column.id == super::ids::COALITION_PROGRAMS)
    };

    let held = [holds(&unnamed), holds(&named), holds(&unnamed)];

    assert_eq!(held, [false, true, false]);
}

fn refuses_coalition_programs(edit: impl FnOnce(&mut Vec<u64>), count: impl FnOnce(u32) -> u32) {
    let open = open_minute_with(1, 3, |_offset, second| second.coalitions[0].program = 1);
    let bytes = with_column_values(&sealed(&open), super::ids::COALITION_PROGRAMS, edit, count);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let read = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert_eq!(read, Err(crate::ReadError::Refused));
}

#[test]
fn a_coalition_program_outside_the_program_table_is_refused() {
    // Goal: no index of a damaged minute reaches past its program table.
    // Method: give the first coalition a program one past the last.
    refuses_coalition_programs(|values| values[0] = 4, |count| count);
}

#[test]
fn coalition_programs_of_fewer_coalitions_than_the_table_are_refused() {
    // Goal: every coalition of a minute that has the column says whether it names a program.
    // Method: write the column empty.
    refuses_coalition_programs(Vec::clear, |_count| 0);
}

#[test]
fn coalition_programs_followed_by_another_value_are_refused() {
    // Goal: a reader takes no column longer than the coalition table.
    // Method: write one value too many.
    refuses_coalition_programs(|values| values.push(0), |count| count);
}

#[test]
fn a_changed_temperature_key_survives_sealing_without_becoming_a_summary() {
    // Goal: a maximum names the key that won that second even if another key wins later.
    // Method: change the CPU key between two ticks, seal and decode both, then check
    // that the summary catalog cannot average those keys.
    use crate::machine::detail;

    let series = Series {
        reading: detail::SENSOR_KEY,
        instance: detail::CPU,
    };
    let keys = [*b"Tp0C", *b"Tm01"].map(u32::from_be_bytes);
    let open = open_minute_with(2, 1, |offset, second| {
        second.machine.push(MachineValue {
            series,
            value: i64::from(keys[usize::try_from(offset).unwrap()]),
        });
    });
    let bytes = sealed(&open);
    let mut decoded = DecodedFile::new();
    MinuteFile::read(bytes.as_slice())
        .unwrap()
        .decode_whole(bytes.as_slice(), &mut decoded)
        .unwrap();

    assert_eq!(decoded.seconds.len(), 2);
    for (second, key) in decoded.seconds.iter().zip(keys) {
        let mut rows = second
            .machine
            .clone()
            .map(|index| &decoded.machine[usize::try_from(index).unwrap()]);
        let winner = rows.find(|row| row.series == series).unwrap();
        assert_eq!(winner.value, i64::from(key));
    }
    assert!(Summarized::reading(series.reading).is_none());
}

#[test]
fn a_series_highest_names_its_second_and_tick() {
    // Goal: a ten-second summary keeps the exact reading of its highest and names it, so a hold
    // reaches it (glossary, Peak).
    // Method: seal a minute whose CPU 3 spikes at second 13 and read span 1's summary.
    let open = open_minute(60, 3);
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let summaries = minute
        .summaries(
            bytes.as_slice(),
            Summarized::reading(CPU_USER.reading).unwrap(),
        )
        .unwrap();

    let (instance, spans) = summaries[0];
    let high = spans[1].high.unwrap();
    assert_eq!(instance, CPU_USER.instance);
    assert_eq!(high.reading.value, 913);
    assert_eq!(
        high.name,
        Name {
            offset: 13,
            run: 0,
            part: 4,
            tick: 53
        }
    );
    assert_eq!(spans[0].first.unwrap().name.offset, 1);
}

#[test]
fn a_whole_mac_column_whose_id_this_build_does_not_make_names_no_series() {
    // Goal: two column ids that differ only in bits no series sets would read as one series held
    // twice, which a line would count twice, so a read takes only the ids this build makes.
    // Method: seal a minute, write it again with a copy of CPU 3's column under its id with bit
    // 48 set, and compare the whole-Mac values of both files' seconds.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::{columns_of, columns_written};
    let bytes = sealed(&open_minute(4, 3));
    let (mut columns, fields) = columns_of(&bytes, MINUTE_MAGIC);
    let cpu = ids::machine(CPU_USER);
    let mut copy = columns
        .iter()
        .find(|column| column.id == cpu)
        .unwrap()
        .clone();
    copy.id |= 1 << 48;
    columns.push(copy);
    columns.sort_by_key(|column| column.id);
    let altered = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let readings = [CPU_USER.reading];
    let mut expected = DecodedFile::new();
    MinuteFile::read(bytes.as_slice())
        .unwrap()
        .decode_machine(bytes.as_slice(), &mut expected, &readings)
        .unwrap();
    let mut read = DecodedFile::new();

    MinuteFile::read(altered.as_slice())
        .unwrap()
        .decode_machine(altered.as_slice(), &mut read, &readings)
        .unwrap();

    assert_eq!(read.machine, expected.machine);
}

#[test]
fn a_whole_mac_reading_a_column_of_which_fails_its_checks_holds_no_value() {
    // Goal: a line that adds up a reading's series reads wrong without one of them, so the
    // read keeps no value of a reading one of whose columns fails its checks, keeps the values
    // of the readings beside it, and names the reading it left out (TASK-224 AC #9). Method:
    // seal a minute of CPU 3's and CPU 4's user ticks and the power reading, write it again
    // with a byte past the values of CPU 4's column, whose CRC still matches, and decode the
    // whole-Mac values of both readings.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::columns_written;
    let cpu_4 = Series {
        reading: CPU_USER.reading,
        instance: 4,
    };
    let power = Series {
        reading: POWER,
        instance: 0,
    };
    let bytes = sealed(&open_minute_with(4, 3, |offset, second| {
        for series in [cpu_4, power] {
            let value = i64::try_from(offset).unwrap();
            second.machine.push(MachineValue { series, value });
        }
    }));
    let (mut columns, fields) = columns_of(&bytes, MINUTE_MAGIC);
    let column = columns
        .iter_mut()
        .find(|column| column.id == ids::machine(cpu_4))
        .unwrap();
    column.bytes.push(0);
    let altered = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let mut read = DecodedFile::new();

    let refused = MinuteFile::read(altered.as_slice())
        .unwrap()
        .decode_machine(altered.as_slice(), &mut read, &[CPU_USER.reading, POWER])
        .unwrap();

    let series: std::collections::BTreeSet<Series> =
        read.machine.iter().map(|value| value.series).collect();
    assert_eq!(
        (refused, series),
        (
            vec![CPU_USER.reading],
            std::collections::BTreeSet::from([power])
        )
    );
}

#[test]
fn a_whole_mac_read_takes_only_the_readings_it_is_asked_for() {
    // Goal: a chart reads only what it draws, so a read of the power reading holds no value of
    // the CPU's, and a CPU column that fails its checks leaves the power line whole rather than
    // name a reading the chart never asked for (TASK-224.1 review, testing.md finding 5).
    // Method: seal a minute of CPU 3's user ticks and the power reading, write it again with a
    // byte past the values of CPU 3's column, whose CRC still matches, and decode the power
    // reading alone.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::columns_written;
    let power = Series {
        reading: POWER,
        instance: 0,
    };
    let bytes = sealed(&open_minute_with(4, 3, |offset, second| {
        let value = i64::try_from(offset).unwrap();
        second.machine.push(MachineValue {
            series: power,
            value,
        });
    }));
    let (mut columns, fields) = columns_of(&bytes, MINUTE_MAGIC);
    let column = columns
        .iter_mut()
        .find(|column| column.id == ids::machine(CPU_USER))
        .unwrap();
    column.bytes.push(0);
    let altered = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let mut read = DecodedFile::new();

    let refused = MinuteFile::read(altered.as_slice())
        .unwrap()
        .decode_machine(altered.as_slice(), &mut read, &[POWER])
        .unwrap();

    let series: std::collections::BTreeSet<Series> =
        read.machine.iter().map(|value| value.series).collect();
    assert_eq!(
        (refused, series, read.machine.len()),
        (vec![], std::collections::BTreeSet::from([power]), 4)
    );
}

#[test]
fn a_whole_decode_reads_the_columns_past_the_first_read_at_once() {
    // Goal: a whole decode of a minute file the disk no longer caches waits on the disk once
    // past the file's first read, however many columns the minute holds, since such a read
    // costs about the same whatever its length.
    // Method: seal a minute of 60 seconds, 1,000 processes and 200 more whole-Mac series, so
    // it holds several columns past its first read, and count the reads a whole decode makes
    // after that first read.
    let bytes = sealed(&open_minute_of_series(60, 1_000, 200));
    let (mut minute, source) = read_counted(&bytes);
    assert!(past_first_read(&minute, |_| true) > 1);

    minute
        .decode_whole(&source, &mut DecodedFile::new())
        .unwrap();

    assert_eq!(source.reads.get(), 1);
}

#[test]
fn a_whole_mac_read_takes_the_columns_of_its_readings_at_once() {
    // Goal: a chart of whole-Mac readings reads a minute file the disk no longer caches in one
    // read past the file's first, however many series its readings hold.
    // Method: seal a minute of 60 seconds and 1,000 more series of CPU 3's reading, each
    // reading values that change every second, so many of its columns lie past the file's
    // first read, and count the reads a read of that reading makes after that first read.
    use super::ids;
    let bytes = sealed(&open_minute_with(60, 3, |offset, second| {
        for instance in 4..1_004 {
            second.machine.push(MachineValue {
                series: Series {
                    reading: CPU_USER.reading,
                    instance,
                },
                value: i64::try_from((offset * 2_654_435_761 + u64::from(instance)) % 1_000_003)
                    .unwrap(),
            });
        }
    }));
    let (mut minute, source) = read_counted(&bytes);
    let machine = |id| matches!(ids::column_of(id), Some(ids::Column::Machine(_)));
    assert!(past_first_read(&minute, machine) > 1);

    minute
        .decode_machine(&source, &mut DecodedFile::new(), &[CPU_USER.reading])
        .unwrap();

    assert_eq!(source.reads.get(), 1);
}

/// The minute file of `bytes`, its first read taken, and a source of `bytes` that counts the
/// reads made after it.
fn read_counted(bytes: &[u8]) -> (MinuteFile, ReadsCounted<'_>) {
    let source = ReadsCounted {
        bytes,
        reads: Cell::new(0),
    };
    let minute = MinuteFile::read(&source).unwrap();
    source.reads.set(0);
    (minute, source)
}

/// The columns of `minute` that `wanted` takes by id and its first read does not hold.
fn past_first_read(minute: &MinuteFile, wanted: impl Fn(u64) -> bool) -> usize {
    let first_read = u64::try_from(FIRST_READ_BYTES).unwrap();
    minute
        .columns()
        .entries()
        .iter()
        .filter(|entry| wanted(entry.id) && u64::from(entry.offset) >= first_read)
        .count()
}

#[test]
fn a_whole_mac_reading_the_minute_never_held_has_no_summaries() {
    // Goal: a reading this build knows that no second of the minute read is a gap to a page,
    // not damage (commit c7281434).
    // Method: seal a minute whose only whole-Mac reading is CPU 3, and read the power reading's
    // summaries.
    let open = open_minute(60, 3);
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    assert!(crate::machine::machine_reading(POWER).is_some());

    let summaries = minute.summaries(bytes.as_slice(), Summarized::reading(POWER).unwrap());

    assert_eq!(summaries, Ok(Vec::new()));
}

/// `open_minute(60, 3)` whose seconds read the full second's whole-Mac readings in place of CPU
/// 3's, each integer times its offset's place in a week of seven and each float one and a half
/// times it, and whose CPU 0 is busier at second 13.
fn open_minute_of_lines() -> DecodedFile {
    open_minute_of_lines_then(|_offset, _second| {})
}

/// `open_minute_of_lines`, each second then edited by `edit`.
fn open_minute_of_lines_then(edit: impl Fn(u64, &mut Second)) -> DecodedFile {
    open_minute_with(60, 3, |offset, second| {
        let (machine, labels) = crate::lines::tests::full_second();
        let scale = u32::try_from(offset % 7 + 1).unwrap();
        second.machine.clear();
        second.labels.clear();
        second.label_text.clear();
        for mut one in machine {
            let reading = crate::machine::machine_reading(one.series.reading).unwrap();
            one.value = match reading.kind {
                Kind::Float => (1.5 * f64::from(scale)).to_bits().cast_signed(),
                Kind::Counter | Kind::Gauge => one.value * i64::from(scale),
            };
            let spike = offset == 13 && one.series.reading == code("cpu_user_ticks");
            if spike && one.series.instance == 0 {
                one.value += 1_000;
            }
            second.machine.push(one);
        }
        second.labels.extend(labels);
        edit(offset, second);
    })
}

/// The summaries of each line the seconds of `open` draw, by line: the first and the highest
/// `line_value` reads of each span, each named by its second, computed apart from the seal's
/// own summaries.
fn line_summaries_of(open: &DecodedFile) -> Vec<(Line, [SeriesSummary; SPANS])> {
    let facts = facts_decode(&open.tables.facts).unwrap();
    let levels = facts
        .levels
        .map(|levels| levels.map(|level| level.logical_cpus));
    let mut labels = open.tables.labels.clone();
    labels.sort_by_key(|label| label.series);
    let mut read = std::collections::BTreeMap::new();
    for (tick, second) in open.tables.ticks.iter().zip(&open.seconds) {
        let range = crate::convert::usize_from_u32(second.machine.start)
            ..crate::convert::usize_from_u32(second.machine.end);
        let mut machine = open.machine[range].to_vec();
        machine.sort_by_key(|value| value.series);
        let readings = SecondReadings::new(tick, &machine, levels, &labels);
        let name = Name {
            offset: minute_offset(tick.wall_ns),
            run: 0,
            part: open.tables.part,
            tick: tick.tick,
        };
        line_each(&readings, |line| {
            let Some(value) = line_value(line, &readings) else {
                return;
            };
            let reading = Reading {
                value: value.to_bits().cast_signed(),
                elapsed: 1,
            };
            let spans = read
                .entry((line.code(), line.instance()))
                .or_insert((line, [const { Vec::new() }; SPANS]));
            let span = usize::try_from(name.offset / 10).unwrap();
            spans.1[span].push(Named { reading, name });
        });
    }
    read.into_values()
        .map(|(line, spans)| (line, spans.map(|named| span_summary(&named))))
        .collect()
}

/// The summaries of each line whose column the minute file `bytes` holds, by line.
fn line_summaries_read(bytes: &[u8]) -> Vec<(Line, [SeriesSummary; SPANS])> {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let codes: Vec<u16> = columns_of(bytes, super::MINUTE_MAGIC)
        .0
        .iter()
        .filter_map(|column| match super::ids::column_of(column.id) {
            Some(super::ids::Column::LineSummary { code }) => Some(code),
            _ => None,
        })
        .collect();
    let mut summaries = Vec::new();
    for code in codes {
        for (instance, spans) in minute
            .summaries(bytes, Summarized::line(code).unwrap())
            .unwrap()
        {
            summaries.push((Line::of(code, instance).unwrap(), spans));
        }
    }
    summaries
}

#[test]
fn each_line_the_seconds_draw_keeps_the_first_and_the_highest_of_each_span() {
    // Goal: a page draws a whole-Mac line's older readings from the line's summary, which the
    // seal computes with the one function that computes the line's seconds (TASK-224 AC #1).
    // Method: seal a minute whose seconds read every reading a line is made of, and compare each
    // line column with the first and the highest that `line_value` reads of each span of the
    // open file's seconds.
    let open = open_minute_of_lines();
    let expected = line_summaries_of(&open);

    let read = line_summaries_read(&sealed(&open));

    assert_eq!(read, expected);
    let mut drawn = crate::lines::tests::full_second_lines();
    drawn.sort_by_key(|line| (line.code(), line.instance()));
    let summarized: Vec<Line> = expected.iter().map(|&(line, _)| line).collect();
    assert_eq!(
        summarized, drawn,
        "the minute draws every line of the full second"
    );
}

#[test]
fn a_line_s_highest_names_its_second_and_tick() {
    // Goal: a line's ten-second summary keeps its exact highest and names it, so a hold reaches
    // it (glossary, Peak).
    // Method: seal the minute of lines, whose CPU 0 is busier at second 13 alone, and read the
    // CPU busy line's second span.
    let bytes = sealed(&open_minute_of_lines());
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let summaries = minute.summaries(
        bytes.as_slice(),
        Summarized::line(Line::CpuBusy.code()).unwrap(),
    );

    let high = summaries.unwrap()[0].1[1].high.unwrap();
    assert_eq!(
        high.name,
        Name {
            offset: 13,
            run: 0,
            part: 4,
            tick: 53
        }
    );
}

#[test]
fn a_line_reads_the_first_value_of_a_series_a_second_holds_twice() {
    // Goal: a line reads the first value of a series a second holds twice, as the series' own
    // column keeps it, so a line never disagrees with the readings it is made of.
    // Method: seal the minute of lines with a second copy of CPU 0's user ticks at second 20, a
    // million ticks higher, and compare its lines with those of the minute without it.
    let once = line_summaries_read(&sealed(&open_minute_of_lines()));
    let open = open_minute_of_lines_then(|offset, second| {
        let user = second
            .machine
            .iter()
            .find(|one| one.series.reading == code("cpu_user_ticks") && one.series.instance == 0);
        if let (20, Some(&first)) = (offset, user) {
            second.machine.push(MachineValue {
                value: first.value + 1_000_000,
                ..first
            });
        }
    });

    let read = line_summaries_read(&sealed(&open));

    assert_eq!(read, once);
}

#[test]
fn a_line_reads_the_clocks_of_a_label_table_out_of_series_order() {
    // Goal: an open file lists its labels in the order its seconds first named them, so a line
    // finds a core's clock whatever that order is.
    // Method: seal the minute of lines with each second naming its clocks from the last core to
    // the first, and compare its lines with those of the minute naming them in order.
    let in_order = line_summaries_read(&sealed(&open_minute_of_lines()));
    let open = open_minute_of_lines_then(|_, second| second.labels.reverse());

    let read = line_summaries_read(&sealed(&open));

    assert_eq!(read, in_order);
}

#[test]
fn a_line_no_second_of_the_minute_drew_has_no_summaries() {
    // Goal: a line whose readings no second of the minute read is a gap to a page, not damage,
    // as a whole-Mac reading's summaries are.
    // Method: seal a minute whose only whole-Mac reading is CPU 3's user ticks, which draw no
    // line, and read the power line's summaries.
    let open = open_minute(60, 3);
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let summaries = minute.summaries(
        bytes.as_slice(),
        Summarized::line(Line::Power.code()).unwrap(),
    );

    assert_eq!(summaries, Ok(Vec::new()));
}

#[test]
fn a_line_this_build_does_not_know_reads_as_missing() {
    // Goal: a minute file a later build sealed may summarize a line this build does not know, and
    // this build reads the file and every line it knows, with the unknown line read as missing.
    // Method: rename the ten-second column of the minute's last line to a code no line has, CRCs
    // made to match, and read what the file summarizes and the renamed line's summaries.
    use super::ids;
    use crate::test_files::{columns_of, columns_written};
    let valid = sealed(&open_minute_of_lines());
    let held: Vec<Summarized> = MinuteFile::read(valid.as_slice())
        .unwrap()
        .summarized()
        .collect();
    let renamed = *held.last().unwrap();
    assert!(renamed.is_line());
    assert_eq!(Summarized::line(u16::MAX), None);
    let (mut columns, fields) = columns_of(&valid, super::MINUTE_MAGIC);
    let id = ids::line_summary(renamed.code());
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    column.id = ids::line_summary(u16::MAX);
    let bytes = columns_written(&(columns, fields), super::MINUTE_MAGIC).unwrap();

    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let summarized: Vec<Summarized> = minute.summarized().collect();
    let summaries = minute.summaries(bytes.as_slice(), renamed);

    assert_eq!(summarized, held[..held.len() - 1]);
    assert_eq!(summaries, Ok(Vec::new()));
}

#[test]
fn a_seal_of_a_minute_whose_facts_fail_their_checks_fails() {
    // Goal: the levels a line reads come from the facts, and a reader refuses a file whose facts
    // fail their checks, so the seal refuses them rather than write a file no reader takes.
    // Method: seal a minute whose facts are bytes no facts encoder writes.
    let mut open = open_minute(4, 1);
    open.tables.facts = b"facts".to_vec();
    let mut bytes = Vec::new();

    let sealed = MinuteEncoder::new().encode(&open, 1_234, &mut bytes);

    assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn a_seal_of_a_minute_of_every_line_allocates_nothing() {
    // Goal: summarizing the lines may not allocate (coding-style.md, Memory).
    // Method: count the allocator's calls over a seal of the minute of lines.
    let open = open_minute_of_lines();
    let mut encoder = MinuteEncoder::new();
    let mut bytes = vec![0_u8; 64 << 20];

    let calls = allocator_calls_in(|| {
        encoder.encode(&open, 9, &mut bytes).unwrap();
    });

    assert_eq!(calls, 0);
}

#[test]
fn refuses_minute_app_summaries_without_members() {
    // Remove the members column from one tool's minute to check that its CPU
    // summary cannot claim a reading with no evidence.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::columns_written;
    let mut columns = columns_of(&sealed(&open_minute(2, 1)), MINUTE_MAGIC);
    columns.0.retain(|column| column.id != ids::MEMBERS);
    let bytes = columns_written(&columns, MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let read = minute.app_summaries(bytes.as_slice(), (0, false), 1);

    assert_eq!(read, Err(crate::ReadError::Refused));
}

#[test]
fn a_member_cannot_move_to_another_populated_span() {
    // Keep both spans populated and the checksum valid. Move only tick nine's
    // evidence into the next span, leaving its process and CPU summary intact.
    let bytes = with_column_values(
        &sealed(&open_minute(20, 3)),
        super::ids::MEMBERS,
        |values| {
            assert_eq!(values[2], 20);
            assert_eq!(values[21], 9);
            assert_eq!(values[22] & 7, 0);
            values[22] |= 1;
        },
        |_| 60,
    );
    let source = bytes.as_slice();
    let mut minute = MinuteFile::read(source).unwrap();
    let mut selected = super::members::SelectedStatuses::default();
    for selection in [Some(&mut selected), None] {
        let read =
            minute.selected_summaries_rows(source, (0, false), 3, 0..1, selection, |_, _, _| {});
        assert_eq!(read, Err(crate::ReadError::Refused));
    }
}

/// Checks that a minute gives its members with its members column rewritten as it was, and is
/// refused with `edit` made to its one coalition's status.
fn refuses_a_coalition_member(edit: fn(&mut u64)) {
    let open = open_minute_with(1, 3, |_offset, second| second.coalitions[0].program = 1);
    let valid = sealed(&open);
    let apps = open.tables.programs.len();
    // Each of the three processes and then the coalition gives its App, its group, its one
    // second, the second and the status, and is one row.
    let read_with = |edit: fn(&mut u64)| {
        let members = super::ids::MEMBERS;
        let bytes = with_column_values(&valid, members, |values| edit(&mut values[19]), |_| 4);
        let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
        minute
            .app_summaries(bytes.as_slice(), (0, false), apps)
            .map(|_summaries| ())
    };

    let unchanged = read_with(|_status| {});
    let changed = read_with(edit);

    assert_eq!(unchanged, Ok(()));
    assert_eq!(changed, Err(crate::ReadError::Refused));
}

#[test]
fn a_coalition_with_a_status_of_memory_is_refused() {
    // Goal: macOS gives a coalition no memory total, so a file that claims one is damaged.
    // Method: mark resident memory in a coalition's status.
    // Resident memory is measure 1, whose two bits follow the span's three and the CPU's two.
    refuses_a_coalition_member(|status| *status |= 1 << 5);
}

#[test]
fn a_member_with_a_status_past_the_coalition_s_mark_is_refused() {
    // Goal: a status holds no bit this build gives no meaning to.
    // Method: set the bit after the coalition's mark.
    refuses_a_coalition_member(|status| *status |= 1 << 24);
}

#[test]
fn an_empty_app_summary_cannot_hide_a_recorded_member() {
    // Goal: a damaged summary cannot silently discard the measurements or losses of a member.
    // Method: keep the one tool's member rows, write its spans as absent with matching CRCs,
    // and try to read its CPU summaries.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::columns_written;
    let valid = sealed(&open_minute(2, 1));
    let (mut columns, fields) = columns_of(&valid, MINUTE_MAGIC);
    let id = ids::app_summary(0);
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    column.bytes = vec![0; SPANS];
    column.count = u32::try_from(SPANS).unwrap();
    let bytes = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let read = minute.app_summaries(bytes.as_slice(), (0, false), 1);
    assert_eq!(read, Err(crate::ReadError::Refused));
}

#[test]
fn an_app_s_summary_sums_its_members_and_leaves_out_withheld_changes() {
    // Goal: an App's CPU over a span sums every member whose change is known, leaves out a
    // withheld change and one across an exec, and counts them as partial.
    // Method: seal a minute of three tools, the third with its CPU withheld at second 5 and
    // across an exec at second 6, and read the third tool's App over span 0, whose first
    // second has no elapsed time.
    let open = open_minute(60, 3);
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let apps = minute.apps(bytes.as_slice()).unwrap();
    let summaries = minute
        .app_summaries(bytes.as_slice(), (0, false), apps.len())
        .unwrap();

    let tool = apps.iter().position(|(_, key)| key == b"tool-2").unwrap();
    let span = summaries[tool][0].unwrap();
    assert_eq!(
        span.sum,
        [1, 2, 3, 4, 7, 8, 9].iter().sum::<i64>() * 3_000_000
    );
    assert_eq!(span.withheld, 2_000_000_000);
    assert_eq!(span.partial, 2);
    assert_eq!(summaries[tool].len(), SPANS);
}

/// The seconds the process group `executable` of the App whose key ends with `app` holds under
/// measure `measure` in the minute file `bytes`, each its offset in the file's seconds and its
/// sum, read with the rows of that App's groups alone.
fn group_seconds_of(
    bytes: &[u8],
    (app, executable): (&[u8], &[u8]),
    measure: usize,
) -> Vec<(usize, AppSecond)> {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let apps = minute.apps(bytes).unwrap();
    let app = u32::try_from(apps.iter().position(|(_, key)| key.ends_with(app)).unwrap()).unwrap();
    let groups = minute.groups(bytes, apps.len()).unwrap();
    let rows = groups.partition_point(|&(owner, _)| owner < app)
        ..groups.partition_point(|&(owner, _)| owner <= app);
    let wanted = rows.start
        + groups[rows.clone()]
            .iter()
            .position(|(_, name)| name == executable)
            .unwrap();
    let mut seconds = Vec::new();
    minute
        .group_seconds_rows(bytes, measure, groups.len(), rows, |group, second, sum| {
            if group == wanted {
                seconds.push((second, sum));
            }
        })
        .unwrap();

    seconds
}

#[test]
fn a_process_group_s_second_sums_its_members_under_a_measure_the_overview_does_not_draw() {
    // Goal: the Apps page charts a process group's seconds under any measure from the group's
    // own seconds, so it reads one App's groups rather than every process row of the minute.
    // Method: seal a minute of 25 processes, of which processes 10 and 24 run Brave's tool-10,
    // each with 3 threads, and read that group's thread count over its App's groups alone.
    let bytes = sealed(&open_minute(60, 25));

    let seconds = group_seconds_of(&bytes, (b"Brave Browser.app", b"tool-10"), THREADS_MEASURE);

    let both = AppSecond {
        known_sum: 6,
        known: 2,
        unknown: 0,
    };
    assert_eq!(
        seconds,
        (0..60).map(|second| (second, both)).collect::<Vec<_>>()
    );
}

#[test]
fn a_group_s_second_sums_its_known_members_and_counts_withheld_ones_as_unknown() {
    // Goal: a chart of a group's, or its App's, newest sixteen minutes draws each second's sum of
    // the members whose change is known, and says a second is partial where a member's change is
    // withheld or across an exec.
    // Method: seal a minute of three tools, the third with its CPU withheld at second 5 and
    // across an exec at second 6, and read the third tool's group's seconds 4 to 7.
    let bytes = sealed(&open_minute(60, 3));

    let seconds = group_seconds_of(&bytes, (b"tool-2", b"tool-2"), 0);

    let known = |known_sum| AppSecond {
        known_sum,
        known: 1,
        unknown: 0,
    };
    let unknown = AppSecond {
        known_sum: 0,
        known: 0,
        unknown: 1,
    };
    assert_eq!(
        seconds[4..8],
        [
            (4, known(4 * 3_000_000)),
            (5, unknown),
            (6, unknown),
            (7, known(7 * 3_000_000)),
        ]
    );
    assert_eq!(seconds.len(), 60);
}

#[test]
fn a_group_s_second_sums_each_of_its_members() {
    // Goal: a group of several processes, such as Brave's helpers of one executable, draws one
    // line of their sum, and a member's withheld change leaves the others' sum, partial.
    // Method: seal a minute of 25 processes, of which 10 and 24 run Brave's tool-10, the last
    // with its CPU withheld at second 20, and read that group's CPU seconds 19 and 20.
    let open = open_minute_with(60, 25, |offset, second| {
        if offset == 20 {
            second.processes[24]
                .usage
                .withhold(USER_NS, Absence::Refused);
        }
    });
    let bytes = sealed(&open);

    let seconds = group_seconds_of(&bytes, (b"Brave Browser.app", b"tool-10"), 0);

    assert_eq!(
        seconds[19..21],
        [
            (
                19,
                AppSecond {
                    known_sum: 19 * (11 + 25) * 1_000_000,
                    known: 2,
                    unknown: 0,
                }
            ),
            (
                20,
                AppSecond {
                    known_sum: 20 * 11 * 1_000_000,
                    known: 1,
                    unknown: 1,
                }
            ),
        ]
    );
}

#[test]
fn a_group_without_a_member_in_a_second_has_no_value_there() {
    // Goal: a chart breaks a group's line at a second the group had no process in, rather than
    // draw a zero there.
    // Method: seal four seconds of three tools, the third absent from second 1, and read the
    // seconds its group holds.
    let bytes = sealed(&open_minute_without_a_row());

    let seconds = group_seconds_of(&bytes, (b"tool-2", b"tool-2"), 1);

    let held: Vec<usize> = seconds.iter().map(|&(second, _)| second).collect();
    assert_eq!(held, [0, 2, 3]);
}

#[test]
fn refuses_a_minute_without_group_seconds() {
    // Remove the groups' resident memory column to check a missing column
    // refuses the read before the reader hands back any group seconds.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::{columns_of, columns_written};
    let mut columns = columns_of(&sealed(&open_minute(4, 3)), MINUTE_MAGIC);
    columns
        .0
        .retain(|column| column.id != ids::group_seconds(1));
    let bytes = columns_written(&columns, MINUTE_MAGIC).unwrap();

    let read = group_seconds_read(&bytes);

    assert_eq!(read.held, Err(()));
    assert_eq!(read.seconds, []);
}

#[test]
fn the_groups_seconds_lie_right_after_the_seconds() {
    // Goal: a chart by App or by process reads each minute's seconds and its groups' seconds in
    // one read.
    // Method: seal a minute and check that each column of the groups' seconds starts where the
    // column before it ends, from the seconds column on.
    use super::ids;
    let bytes = sealed(&open_minute(60, 3));
    let minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let entry = |id: u64| *minute.columns.entry(id).unwrap();

    let mut end = {
        let seconds = entry(ids::SECONDS);
        seconds.offset + seconds.stored_bytes
    };

    for measure in 0..MEASURES.len() {
        let column = entry(ids::group_seconds(measure));
        assert_eq!(column.offset, end, "measure {measure}");
        end = column.offset + column.stored_bytes;
    }
}

/// A minute whose groups' seconds take the seal several passes: 120 seconds, two ticks in each
/// wall second, of 1,000 processes, each its own App and group, 120,000 rows against the 131,072
/// a minute holds, so 10,000 groups' measures of 240 staged values against the staging's 524,288.
fn open_minute_of_many_apps() -> DecodedFile {
    open_minute_programs(120, 1_000, app_programs, |offset, second| {
        second.tick.wall_ns = MINUTE_NS + offset / 2 * 1_000_000_000 + offset % 2 * 500_000_000;
        for (entry, process) in (0_u32..).zip(second.processes.iter_mut()) {
            process.program = entry;
        }
    })
}

#[test]
fn a_seal_of_a_group_second_summing_past_what_a_minute_holds_fails() {
    // Goal: a minute file holds no group second past its sum bound (bounds.rs, `MINUTE_SUM_MAX`),
    // even where the second's ten-second span sums within it, which only an open file a hand or
    // a fault made holds.
    // Method: give tool-0 a resident memory past the bound at second 1 and its negation at
    // second 2, so span 0 sums within the bound, and seal the minute.
    let past = i64::try_from(crate::bounds::MINUTE_SUM_MAX + 1).unwrap();
    let open = open_minute_with(4, 3, |offset, second| {
        let resident = match offset {
            1 => past,
            2 => -past,
            _ => return,
        };
        let mut values = [0; PROCESS_READINGS];
        values[RESIDENT_BYTES] = resident;
        second.processes[0].usage = Usage::read(values);
    });
    let mut bytes = vec![0_u8; 64 << 20];

    let sealed = MinuteEncoder::new().encode(&open, 9, &mut bytes);

    assert!(sealed.is_err());
}

#[test]
fn each_column_of_the_owners_seconds_keeps_the_measure_it_was_sealed_under() {
    // Goal: a column id names its measure by its place in `MEASURES`, so files already sealed
    // keep their meaning only while every measure keeps its place.
    // Method: name the measure of each place.
    let names = MEASURES.map(|measure| measure.name);

    assert_eq!(
        names,
        [
            "cpu_ns",
            "resident_bytes",
            "disk_bytes",
            "energy_nj",
            "disk_read_bytes",
            "disk_written_bytes",
            "idle_wakeups",
            "pageins",
            "footprint_bytes",
            "threads",
        ]
    );
}

/// Each second's resident memory, as its process's number, its second and its sum, that the
/// process groups' seconds of the minute of `open_minute_of_many_apps` hold, every group of which
/// runs one process of its own.
fn many_groups_resident() -> Vec<(i64, usize, i64)> {
    let bytes = sealed(&open_minute_of_many_apps());
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let apps = minute.apps(bytes.as_slice()).unwrap();
    let groups = minute.groups(bytes.as_slice(), apps.len()).unwrap();
    let process_of =
        |name: &[u8]| -> i64 { std::str::from_utf8(&name[4..]).unwrap().parse().unwrap() };
    let mut read = Vec::new();
    minute
        .group_seconds_rows(
            bytes.as_slice(),
            1,
            groups.len(),
            0..groups.len(),
            |group, second, sum| {
                read.push((process_of(&groups[group].1), second, sum.known_sum));
            },
        )
        .unwrap();
    read.sort_unstable();
    read
}

#[test]
fn groups_whose_seconds_take_several_passes_read_back_each_sum() {
    // Goal: a minute whose groups' seconds do not fit the seal's staging in one pass, which a
    // minute of a few hundred groups reaches, still keeps every group's every second.
    // Method: seal the minute of `open_minute_of_many_apps` and read every group's resident
    // memory back against each process's own.
    let read = many_groups_resident();

    let written: Vec<(i64, usize, i64)> = (0..1_000)
        .flat_map(|process| {
            (0..120).map(move |second| {
                let resident = ((process + 1) << 20) + i64::try_from(second).unwrap();
                (process, second, resident)
            })
        })
        .collect();
    assert_eq!(read, written);
}

macro_rules! allocates_nothing_cases {
    ($($name:ident: $open:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: the collector seals every minute, so a seal may not allocate
                // (coding-style.md, Memory).
                // Method: make the encoder and an output with room for the file, then count the
                // allocator's calls over two seals of the minute.
                let open: DecodedFile = $open;
                let mut encoder = MinuteEncoder::new();
                let mut bytes = vec![0_u8; 64 << 20];

                let calls = allocator_calls_in(|| {
                    for _seal in 0..2 {
                        encoder.encode(&open, 9, &mut bytes).unwrap();
                    }
                });

                assert_eq!(calls, 0);
            }
        )*
    };
}

allocates_nothing_cases! {
    a_seal_of_a_thousand_processes_allocates_nothing: open_minute(60, 1_000);
    a_seal_of_more_coalitions_than_processes_allocates_nothing:
        open_minute_of_coalitions(60, 400, 700);
    a_seal_of_coalitions_with_programs_allocates_nothing:
        open_minute_with(60, 400, |_offset, second| second.coalitions[0].program = 13);
    a_seal_whose_apps_seconds_take_several_passes_allocates_nothing: open_minute_of_many_apps();
}

macro_rules! reads_again_allocating_nothing_cases {
    ($($name:ident: $open:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a page that groups an hour's Apps reads sixty minute files whole one
                // after another, so the reader keeps its buffers across them and allocates
                // nothing for a file no larger than one it read, since megabytes allocated and
                // freed a file stay in the app's footprint long after the read.
                // Method: seal the minute, read it whole once, and count the allocator's calls
                // over a second whole read of it.
                let open: DecodedFile = $open;
                let bytes = sealed(&open);
                let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
                let mut read = DecodedFile::new();
                minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

                let calls = allocator_calls_in(|| {
                    minute.decode_whole(bytes.as_slice(), &mut read).unwrap();
                });

                assert_eq!(calls, 0);
            }
        )*
    };
}

reads_again_allocating_nothing_cases! {
    a_second_whole_read_of_a_minute_of_two_thousand_processes_allocates_nothing:
        open_minute(60, 2_000);
    a_second_whole_read_of_a_minute_of_more_coalitions_than_processes_allocates_nothing:
        open_minute_of_coalitions(60, 400, 700);
    a_second_whole_read_of_a_minute_of_every_whole_mac_reading_allocates_nothing:
        open_minute_of_lines();
}

#[test]
fn a_seal_of_more_whole_mac_readings_than_a_file_has_series_allocates_nothing() {
    // Goal: listing a minute's whole-Mac series may not allocate however many readings its
    // seconds hold (coding-style.md, Memory). A Mac of 1,390 series reads 83,400 in a minute.
    // Method: give each of 60 seconds 400 series, 24,060 readings in all against the 16,384
    // series a file names at most, and count the allocator's calls over a seal.
    let open = open_minute_of_series(60, 10, 400);
    let mut encoder = MinuteEncoder::new();
    let mut bytes = vec![0_u8; 64 << 20];

    let calls = allocator_calls_in(|| {
        encoder.encode(&open, 9, &mut bytes).unwrap();
    });

    assert_eq!(calls, 0);
}

#[test]
fn a_minute_naming_more_whole_mac_series_than_a_file_holds_is_refused() {
    // Goal: a file names at most 16,384 whole-Mac series (bounds.rs), which the process's writer
    // keeps, so an open file naming more is not one it wrote and its seal fails rather than grow
    // the encoder's tables.
    // Method: give each of 5 seconds 4,000 distinct series, 20,000 in all, and seal it.
    let mut open = open_minute_of_series(5, 10, 0);
    let mut instance = CPU_USER.instance;
    for value in &mut open.machine {
        value.series.instance = instance;
        instance += 1;
    }
    let extra = 20_000 - open.machine.len();
    for _ in 0..extra {
        open.machine.push(MachineValue {
            series: Series {
                reading: CPU_USER.reading,
                instance,
            },
            value: 1,
        });
        instance += 1;
    }
    let seconds = u32::try_from(open.seconds.len()).unwrap();
    let per_second = u32::try_from(open.machine.len()).unwrap() / seconds;
    for (index, second) in (0_u32..).zip(open.seconds.iter_mut()) {
        second.machine = index * per_second..(index + 1) * per_second;
    }
    let mut bytes = vec![0_u8; 64 << 20];

    let sealed = MinuteEncoder::new().encode(&open, 9, &mut bytes);

    assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

/// The power reading, whose summaries keep a float's bits.
const POWER: u16 = 2;

/// `bytes`, a sealed minute, with CPU 3's summaries moved to the power reading's one instance
/// and the highest of span 1 set to `bits`, every CRC made to match.
fn with_power_high(bytes: &[u8], bits: i64) -> Vec<u8> {
    use super::ids;
    use crate::summary::{series_summary_decode, series_summary_encode};
    use crate::test_files::{columns_of, columns_written};
    use crate::varint::{Cursor, Writer};

    let (mut columns, fields) = columns_of(bytes, super::MINUTE_MAGIC);
    let cpu = ids::machine_summary(CPU_USER.reading);
    let column = columns.iter_mut().find(|column| column.id == cpu).unwrap();
    let mut cursor = Cursor::new(&column.bytes);
    assert_eq!(cursor.unsigned().unwrap(), u64::from(CPU_USER.instance));
    let mut spans: Vec<_> = (0..SPANS)
        .map(|_| series_summary_decode(&mut cursor).unwrap().0)
        .collect();
    let mut high = spans[1].high.unwrap();
    high.reading.value = bits;
    spans[1].high = Some(high);
    let mut raw = vec![0; 4_096];
    let mut writer = Writer::new(&mut raw);
    writer.unsigned(0).unwrap();
    for span in &spans {
        series_summary_encode(span, &mut writer).unwrap();
    }
    let length = writer.length();
    raw.truncate(length);
    column.bytes = raw;
    column.id = ids::machine_summary(POWER);
    columns.sort_by_key(|column| column.id);
    columns_written(&(columns, fields), super::MINUTE_MAGIC).unwrap()
}

macro_rules! float_summary_cases {
    ($($name:ident: $value:expr => $read:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a reader refuses a summary whose float is not a number or infinite, and
                // reads one whose float is finite.
                // Method: write a minute whose power summary keeps the float as its highest,
                // and read the power summaries.
                let bytes = with_power_high(&sealed(&open_minute(60, 3)), $value);
                let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

                let power = Summarized::reading(POWER).unwrap();
                let summaries = minute.summaries(bytes.as_slice(), power);

                assert_eq!(summaries.is_ok(), $read);
            }
        )*
    };
}

float_summary_cases! {
    a_power_summary_of_a_finite_float_reads: 1.5_f64.to_bits().cast_signed() => true;
    a_power_summary_of_a_float_that_is_not_a_number_is_refused:
        f64::NAN.to_bits().cast_signed() => false;
    a_power_summary_of_an_infinite_float_is_refused:
        f64::INFINITY.to_bits().cast_signed() => false;
    a_power_summary_of_a_negative_infinite_float_is_refused:
        f64::NEG_INFINITY.to_bits().cast_signed() => false;
}

#[test]
fn a_minute_s_summaries_and_app_tables_lie_before_its_seconds() {
    // Goal: a page of an hour or more reads a minute's App tables and summaries in one read
    // after its header, without reading past the seconds it does not draw.
    // Method: seal a minute and compare where each column lies with where its seconds start.
    use super::ids;
    let bytes = sealed(&open_minute(60, 3));
    let minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let start = |id: u64| minute.columns.entry(id).unwrap().offset;

    let seconds = start(ids::SECONDS);
    let summaries = [
        ids::APPS,
        ids::GROUPS,
        ids::app_summary(0),
        ids::group_summary(0),
        ids::machine_summary(CPU_USER.reading),
    ];

    for id in summaries {
        assert!(start(id) < seconds, "{id:#x}");
    }
}

#[test]
fn a_kept_reading_named_in_another_span_is_refused() {
    // Goal: a summary whose highest names a second outside its own ten-second span is refused,
    // so a hold of the peak never lands outside the span the chart drew it in (review SP2).
    // Method: move the highest of CPU 3's span 1 to second 5, in span 0, CRCs made to match.
    use super::ids;
    use crate::summary::{series_summary_decode, series_summary_encode};
    use crate::test_files::{columns_of, columns_written};
    use crate::varint::{Cursor, Writer};
    let valid = sealed(&open_minute(60, 3));
    let (mut columns, fields) = columns_of(&valid, super::MINUTE_MAGIC);
    let cpu = ids::machine_summary(CPU_USER.reading);
    let column = columns.iter_mut().find(|column| column.id == cpu).unwrap();
    let mut cursor = Cursor::new(&column.bytes);
    let instance = cursor.unsigned().unwrap();
    let mut spans: Vec<_> = (0..SPANS)
        .map(|_| series_summary_decode(&mut cursor).unwrap().0)
        .collect();
    let mut high = spans[1].high.unwrap();
    high.name.offset = 5;
    spans[1].high = Some(high);
    let mut raw = vec![0; 4_096];
    let mut writer = Writer::new(&mut raw);
    writer.unsigned(instance).unwrap();
    for span in &spans {
        series_summary_encode(span, &mut writer).unwrap();
    }
    let length = writer.length();
    raw.truncate(length);
    column.bytes = raw;
    let bytes = columns_written(&(columns, fields), super::MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let summaries = minute.summaries(
        bytes.as_slice(),
        Summarized::reading(CPU_USER.reading).unwrap(),
    );

    assert!(summaries.is_err());
}

/// `open_minute` of four processes, where process 1 has every reading withheld in each second,
/// as no baseline at second 0 and as gone after, process 3 has its counters withheld as exit
/// unknown and its gauges as gone at second 7, and the coalition's CPU time went back at
/// second 9.
fn open_minute_withholding() -> DecodedFile {
    open_minute_with(12, 4, |offset, second| {
        let every = if offset == 0 {
            Absence::NoBaseline
        } else {
            Absence::Gone
        };
        for reading in 0..PROCESS_READINGS {
            second.processes[1].usage.withhold(reading, every);
        }
        if offset == 7 {
            for reading in 0..PROCESS_READINGS {
                let absence = if reading < crate::second::PROCESS_GAUGE_FIRST {
                    Absence::ExitUnknown
                } else {
                    Absence::Gone
                };
                second.processes[3].usage.withhold(reading, absence);
            }
        }
        if offset == 9 {
            second.coalitions[0].usage.withhold(2, Absence::WentBack);
        }
    })
}

#[test]
fn a_row_withheld_in_every_reading_takes_its_place_once() {
    // Goal: a process row whose readings are absent together stores its place once, with a
    // bitmap of its absent readings and their reasons, not once for each reading, and every
    // reason reads back.
    // Method: seal a minute whose process 1 is withheld in every reading of its twelve seconds
    // and process 3 in every reading of one second, with two reasons, and count the values of
    // the one absences column against two and a reason for each absent reading of each row.
    use super::ids;
    let open = open_minute_withholding();
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut read = DecodedFile::new();

    minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

    // Process 1's twelve rows, process 3's one and process 2's CPU at second 5.
    let rows = 12 + 1;
    let values = rows * (2 + PROCESS_READINGS) + (2 + 1);
    let absences = minute.columns.entry(ids::PROCESS_ABSENCES).unwrap();
    assert_eq!(absences.value_count, u32::try_from(values).unwrap());
    let coalition_absences = minute.columns.entry(ids::COALITION_ABSENCES).unwrap();
    assert_eq!(coalition_absences.value_count, 3);
    assert_eq!(read.process_rows, open.process_rows);
    assert_eq!(read.coalition_rows, open.coalition_rows);
}

/// The minute of `open_minute_withholding` with its process absences column's values changed by
/// `edit` and the count of values its entry gives changed from theirs by `count`, CRCs made to
/// match.
fn with_process_absences(
    edit: impl FnOnce(&mut Vec<u64>),
    count: impl FnOnce(u32) -> u32,
) -> Vec<u8> {
    let valid = sealed(&open_minute_withholding());
    with_column_values(&valid, super::ids::PROCESS_ABSENCES, edit, count)
}

/// The minute file `valid` with its column of id `id`, read as unsigned varints, changed by
/// `edit`, and its count of values set by `count` from the count after `edit`.
fn with_column_values(
    valid: &[u8],
    id: u64,
    edit: impl FnOnce(&mut Vec<u64>),
    count: impl FnOnce(u32) -> u32,
) -> Vec<u8> {
    use crate::test_files::{columns_of, columns_written};
    use crate::varint::{Cursor, Writer};
    let (mut columns, fields) = columns_of(valid, super::MINUTE_MAGIC);
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    let mut cursor = Cursor::new(&column.bytes);
    let mut values = Vec::new();
    while !cursor.is_empty() {
        values.push(cursor.unsigned().unwrap());
    }
    edit(&mut values);
    let mut bytes = vec![0; 65_536];
    let mut writer = Writer::new(&mut bytes);
    for &value in &values {
        writer.unsigned(value).unwrap();
    }
    let length = writer.length();
    bytes.truncate(length);
    column.bytes = bytes;
    column.count = count(u32::try_from(values.len()).unwrap());
    columns_written(&(columns, fields), super::MINUTE_MAGIC).unwrap()
}

#[test]
fn an_absences_column_rewritten_unchanged_reads() {
    // Goal: the damage cases below fail on their damage alone, since rewriting the column as it
    // was keeps a minute that reads.
    // Method: rewrite the process absences column of `open_minute_withholding` unchanged and
    // read the minute whole.
    let bytes = with_process_absences(|_| {}, |count| count);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let decoded = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(decoded.is_ok());
}

/// The labels `decode_labels` reads from `open_minute(4, 3)` sealed, whose one label is cpu3's,
/// with its labels column's values changed by `edit` and its count kept at one label, CRCs made to
/// match, after `decode_machine` read CPU 3's reading.
fn labels_read_with(edit: impl FnOnce(&mut Vec<u64>)) -> (Result<(), ()>, DecodedFile) {
    let valid = sealed(&open_minute(4, 3));
    let bytes = with_column_values(&valid, super::ids::LABELS, edit, |_| 1);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut file = DecodedFile::new();
    minute
        .decode_machine(bytes.as_slice(), &mut file, &[CPU_USER.reading])
        .unwrap();
    let read = minute.decode_labels(bytes.as_slice(), &mut file);
    (read.map_err(|_| ()), file)
}

#[test]
fn a_labels_column_rewritten_unchanged_reads_its_label() {
    // Goal: the damage case below fails on its damage alone, since rewriting the column as it was
    // keeps cpu3's label. Method: rewrite the labels column unchanged and read its labels.
    let (read, file) = labels_read_with(|_| {});

    assert_eq!(read, Ok(()));
    assert_eq!(file.tables.labels.len(), 1);
    assert_eq!(file.tables.label_text, b"cpu3");
}

#[test]
fn a_labels_column_failing_its_checks_after_a_label_leaves_no_label() {
    // Goal: a line that reads a label the file lacks reads no value, so a labels column that
    // fails its checks after a label it read leaves no label behind for a line to read. Method:
    // rewrite the labels column with a value past its one label and read its labels.
    let (read, file) = labels_read_with(|values| values.push(0));

    assert_eq!(read, Err(()));
    assert_eq!(file.tables.labels, []);
    assert_eq!(file.tables.label_text, b"");
}

/// A test for each damage to the process absences column of `open_minute_withholding`, whose
/// first row is process 1 at second 0 withheld in every reading and which has 48 process rows:
/// the edit to its values and the change to the count of values its entry gives.
macro_rules! refused_absences_cases {
    ($($name:ident: $edit:expr, $count:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the reader refuses an absences column so damaged, so a damaged column never
            // withholds a reading of another row.
            // Method: rewrite the column with the damage, CRCs made to match, and read the
            // minute whole.
            let bytes = with_process_absences($edit, $count);
            let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

            let decoded = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

            assert!(decoded.is_err());
        }
    )*};
}

refused_absences_cases! {
    refuses_absences_placing_a_row_past_the_rows: |values| values[0] = 48, |count| count;
    refuses_absences_naming_no_absent_reading:
        |values| {
            values[1] = 0;
            values.drain(2..2 + PROCESS_READINGS);
        },
        |count| count;
    refuses_absences_naming_a_reading_past_the_readings:
        |values| {
            values[1] = (1 << (PROCESS_READINGS + 1)) - 1;
            values.insert(2, 2);
        },
        |count| count;
    refuses_absences_holding_a_value_past_the_last_row: |values| values.push(0), |count| count;
    refuses_absences_whose_count_names_a_value_more_than_they_hold: |_| {}, |count| count + 1;
    refuses_absences_whose_count_names_a_value_fewer_than_they_hold: |_| {}, |count| count - 1;
}

/// `open_minute(4, 3)` sealed, with its column of the groups' resident memory seconds changed by
/// `edit` and its count of values set by `count`. Each group has one member, known in each of the
/// four seconds, so each group's values are its bitmap's two words, then a known count of 1, an
/// unknown count of 0 and the change of its sum, a second at a time, and tool-0, the first group,
/// starts at 1 MiB.
fn with_group_seconds(edit: impl FnOnce(&mut Vec<u64>), count: impl FnOnce(u32) -> u32) -> Vec<u8> {
    use crate::varint::zigzag;
    let valid = sealed(&open_minute(4, 3));
    with_column_values(
        &valid,
        super::ids::group_seconds(1),
        |values| {
            assert_eq!(values[..5], [0b1111, 0, 1, 0, zigzag(1 << 20)]);
            assert_eq!(values.len(), 3 * (2 + 4 * 3));
            edit(values);
        },
        count,
    )
}

/// What `group_seconds_rows` hands back from the resident memory column of a minute file: each
/// group second it handed `each`, as its group, its second and its sum, and its result.
#[derive(Debug, PartialEq)]
struct GroupSecondsRead {
    seconds: Vec<(usize, usize, AppSecond)>,
    held: Result<(), ()>,
}

/// The `GroupSecondsRead` of the minute file `bytes`.
fn group_seconds_read(bytes: &[u8]) -> GroupSecondsRead {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let apps = minute.apps(bytes).unwrap().len();
    let groups = minute.groups(bytes, apps).unwrap().len();
    let mut seconds = Vec::new();
    let held = minute.group_seconds_rows(bytes, 1, groups, 0..groups, |group, second, sum| {
        seconds.push((group, second, sum));
    });
    GroupSecondsRead {
        seconds,
        held: held.map_err(|_| ()),
    }
}

#[test]
fn a_groups_seconds_column_rewritten_unchanged_reads_as_sealed() {
    // Goal: the damage cases below fail on their damage alone, since rewriting the column as it
    // was keeps every group's seconds.
    // Method: rewrite the resident memory column of the groups' seconds unchanged and compare
    // what it reads with the sealed minute's.
    let bytes = with_group_seconds(|_| {}, |count| count);

    let read = group_seconds_read(&bytes);

    assert_eq!(read, group_seconds_read(&sealed(&open_minute(4, 3))));
    assert_eq!(read.seconds.len(), 3 * 4);
}

/// A test for each damage to the column of `with_group_seconds`: the edit to its values and the
/// change to the count of values its entry gives.
macro_rules! refused_group_seconds_cases {
    ($($name:ident: $edit:expr, $count:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the reader refuses a group seconds column so damaged, before it hands a
            // page any second of it, so a chart never draws a reading the seal did not write.
            // Method: rewrite the column with the damage, CRCs made to match, and read it.
            let bytes = with_group_seconds($edit, $count);

            let read = group_seconds_read(&bytes);

            assert_eq!(read.held, Err(()));
            assert_eq!(read.seconds, []);
        }
    )*};
}

refused_group_seconds_cases! {
    refuses_group_seconds_naming_a_second_past_the_files:
        |values| {
            values[0] = 0b1_1111;
            values.splice(2 + 4 * 3..2 + 4 * 3, [1, 0, crate::varint::zigzag(1)]);
        },
        |count| count;
    refuses_a_group_second_of_no_members:
        |values| {
            values[2] = 0;
            values.remove(4);
        },
        |count| count;
    refuses_a_group_second_of_more_members_than_a_second_holds:
        |values| values[3] = u64::try_from(crate::bounds::SECOND_MEMBERS_MAX).unwrap(),
        |count| count;
    refuses_a_group_second_summing_past_what_a_minute_holds:
        |values| {
            let past = i64::try_from(crate::bounds::MINUTE_SUM_MAX + 1).unwrap();
            values[4] = crate::varint::zigzag(past);
        },
        |count| count;
    refuses_group_seconds_holding_a_value_past_the_last_group:
        |values| values.push(0),
        |count| count;
    refuses_group_seconds_whose_count_names_a_value_more_than_they_hold:
        |_| {},
        |count| count + 1;
    refuses_group_seconds_whose_count_names_a_value_fewer_than_they_hold:
        |_| {},
        |count| count - 1;
}

/// A test for each group seconds column at a bound a second may reach: the edit to the column of
/// `with_group_seconds` and tool-0's first second it then reads.
macro_rules! group_seconds_at_a_bound_cases {
    ($($name:ident: $edit:expr, $first:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the reader's bounds refuse only past what a seal writes, so a busy second
            // still reads.
            // Method: rewrite the column with tool-0's first second at the bound and read it.
            let bytes = with_group_seconds($edit, |count| count);

            let read = group_seconds_read(&bytes);

            assert_eq!(read.held, Ok(()));
            assert_eq!(read.seconds[0], (0, 0, $first));
        }
    )*};
}

group_seconds_at_a_bound_cases! {
    reads_a_group_second_of_as_many_members_as_a_second_holds:
        |values| values[3] = u64::try_from(crate::bounds::SECOND_MEMBERS_MAX - 1).unwrap(),
        AppSecond {
            known_sum: 1 << 20,
            known: 1,
            unknown: u32::try_from(crate::bounds::SECOND_MEMBERS_MAX - 1).unwrap(),
        };
    reads_a_group_second_summing_what_a_minute_holds:
        |values| {
            let most = i64::try_from(crate::bounds::MINUTE_SUM_MAX).unwrap();
            values[4] = crate::varint::zigzag(most);
            values[7] = crate::varint::zigzag(-most);
        },
        AppSecond {
            known_sum: i64::try_from(crate::bounds::MINUTE_SUM_MAX).unwrap(),
            known: 1,
            unknown: 0,
        };
}

#[test]
fn processes_and_events_out_of_order_read_back() {
    // Goal: a process table whose pids, unique ids and starts go back, and events whose
    // processes go back and whose seconds skip, read back exactly, though each is stored as its
    // change from the one before.
    // Method: seal a minute whose processes run from the highest pid down, one with no unique
    // id, and whose events at seconds 3 and 10 name process 4 and then process 0, and compare
    // the minute read back with the open file.
    let open = open_minute_with(12, 5, |offset, second| {
        for (index, process) in second.processes.iter_mut().enumerate() {
            let place = i32::try_from(index).unwrap();
            process.identity.pid = 90_000 - place * 7;
            process.identity.start_awake_ns = u64::MAX - u64::try_from(index).unwrap();
        }
        second.processes[2].identity.unique_id = 0;
        if offset == 3 {
            second.events.push(SecondEvent {
                exit: None,
                number: 900,
                kind: EventKind::Exec,
                identity: second.processes[4].identity,
                program: 4,
            });
        }
        if offset == 10 {
            second.events.push(SecondEvent {
                exit: None,
                number: 2,
                kind: EventKind::Exit(crate::second::ExitNoticed::AlreadyExited),
                identity: second.processes[0].identity,
                program: 0,
            });
        }
    });
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut read = DecodedFile::new();

    minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

    assert_eq!(read.tables.processes, open.tables.processes);
    assert_eq!(read.events, open.events);
    assert_eq!(read.seconds, open.seconds);
}

/// The length and CRC32C of each chunked seal, including the member
/// and machine coverage columns. The adjacent test compares both seal paths.
const SEALED: [(&str, usize, u32); 5] = [
    ("sixty seconds of twelve processes", 10_906, 828_021_982),
    ("withheld readings", 5_934, 1_098_803_375),
    ("400 whole-Mac series a second", 38_899, 1_739_918_572),
    ("sixty seconds of 2,000 processes", 476_041, 3_330_421_451),
    ("1,200 Apps", 132_013, 281_842_489),
];

#[test]
fn the_chunked_seal_keeps_the_pinned_encoding_of_each_minute() {
    // Goal: a change to the seal's output must be noticed, even in an optional column.
    // Method: seal the open files the other seal tests use, one of 2,000 processes, whose
    // readings take five passes over the open file, and one of 1,200 Apps, whose summaries take
    // two, and compare each file's length and CRC32C with those pinned.
    let mut opens = [
        open_minute(60, 12),
        open_minute_withholding(),
        open_minute_of_series(60, 10, 400),
        open_minute(60, 2_000),
        open_minute_of_apps(1_200),
    ];
    // The pinned files numbered creations from zero, sharing that first entry across
    // ticks. Restore those ids in the decoded table to exercise the same seal inputs.
    for open in &mut opens {
        for process in &mut open.tables.processes {
            process.identity.unique_id -= 1;
        }
    }

    let written: Vec<(&str, usize, u32)> = SEALED
        .iter()
        .zip(&opens)
        .map(|((name, _, _), open)| {
            let bytes = sealed(open);
            (*name, bytes.len(), crate::crc::crc32c(&bytes))
        })
        .collect();

    assert_eq!(written, SEALED);
}

#[test]
fn a_seal_from_the_open_file_s_passes_writes_what_a_seal_of_the_whole_minute_writes() {
    // Goal: the recording process reads an open file's tables and then its seconds in passes,
    // never holding its rows, and writes the minute file a seal of the whole decoded minute
    // writes.
    // Method: write the open file of a minute of 2,000 processes, read its tables alone, seal it
    // from passes over its bytes, and compare with the seal of the whole minute read back.
    let bytes = open_minute_bytes(60, 2_000, programs, |_offset, _second| {});
    let mut whole = DecodedFile::new();
    let mut reader = OpenFileReader::new();
    reader.read(bytes.as_slice(), &mut whole);
    let mut tables = OpenTables::new();
    reader.read_tables(bytes.as_slice(), &mut tables);
    let mut sealed_passes = Vec::new();

    MinuteEncoder::new()
        .encode_open(
            &tables,
            &mut reader,
            bytes.as_slice(),
            1_234,
            &mut sealed_passes,
        )
        .unwrap();

    assert_eq!(tables.processes, whole.tables.processes);
    assert_eq!(digest(&sealed_passes), digest(&sealed(&whole)));
}

#[test]
fn a_large_seal_after_a_small_one_keeps_every_byte_without_allocating() {
    // Cross the first batch of each scratch buffer, then compare each refill with a
    // whole-file seal. One column exceeds the usual 4,096 owners per pass. The second
    // tick uses the gauges of the first.
    static LONG_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
        (0..4_500)
            .map(|entry| format!("tool-{entry}-{}", "x".repeat(30)))
            .collect()
    });
    let large = open_minute_bytes(
        2,
        9_000,
        |entry| Program {
            executable_name: LONG_NAMES[usize::try_from(entry).unwrap()].as_bytes(),
            app_path: None,
        },
        |_, second| {
            for (index, process) in second.processes.iter_mut().enumerate() {
                process.program = u32::try_from(index % 4_500).unwrap();
            }
        },
    );
    let small = open_minute_bytes(2, 3, programs, |_, _| {});
    let mut reader = OpenFileReader::for_sealing().unwrap();
    let mut tables = OpenTables::for_sealing().unwrap();
    let mut encoder = MinuteEncoder::for_sealing().unwrap();
    let mut whole = DecodedFile::new();

    for source in [&large, &small, &large] {
        let bytes = source.as_slice();
        assert!(!OpenFileReader::new().read(bytes, &mut whole).stopped_early);
        let expected = sealed(&whole);
        let mut output = Vec::with_capacity(expected.len());

        let calls = allocator_calls_in(|| {
            assert!(!reader.read_tables(bytes, &mut tables).stopped_early);
            encoder
                .encode_open(&tables, &mut reader, bytes, 1_234, &mut output)
                .unwrap();
            reader.release().unwrap();
            for result in tables.release().into_iter().chain(encoder.release()) {
                result.unwrap();
            }
        });

        assert_eq!(calls, 0);
        assert_eq!(output, expected);
    }
}

/// The length and CRC32C of `bytes`.
fn digest(bytes: &[u8]) -> (usize, u32) {
    (bytes.len(), crate::crc::crc32c(bytes))
}

#[test]
fn recognizes_only_ten_second_app_summaries_in_a_minute() {
    // Clear the ten-second field of the CPU summary id and check that
    // the directory reader no longer identifies the column.
    use super::ids;
    let id = ids::app_summary(0) & !(1 << 32);
    assert_eq!(ids::column_of(id), None);
}

#[test]
fn each_column_id_names_the_column_it_was_made_for() {
    // Goal: a tool that reads a minute file's directory names each column by the id the encoder
    // gave it, so a change to how ids are laid out cannot name a column wrongly.
    // Method: read back the id of every kind of column and an id no column has.
    use super::ids::{self, Column};
    let mut made = vec![
        (ids::APPS, Column::Apps),
        (ids::GROUPS, Column::Groups),
        (ids::MEMBERS, Column::Members),
        (ids::LINE_COUNTS, Column::LineCounts),
        (ids::SECONDS, Column::Seconds),
        (ids::PROGRAMS, Column::Programs),
        (ids::PROCESSES, Column::Processes),
        (ids::COALITIONS, Column::Coalitions),
        (ids::COALITION_PROGRAMS, Column::CoalitionPrograms),
        (ids::LABELS, Column::Labels),
        (ids::PROCESS_PRESENCE, Column::ProcessPresence),
        (ids::PROCESS_ABSENCES, Column::ProcessAbsences),
        (ids::PROCESS_ATTRIBUTION, Column::ProcessAttribution),
        (ids::PROCESS_NETWORK, Column::ProcessNetwork),
        (ids::COALITION_PRESENCE, Column::CoalitionPresence),
        (ids::COALITION_ABSENCES, Column::CoalitionAbsences),
        (ids::EVENTS, Column::Events),
        (ids::machine(CPU_USER), Column::Machine(CPU_USER)),
    ];
    made.extend(
        (0..PROCESS_READINGS)
            .map(|reading| (ids::process_values(reading), Column::ProcessValues(reading))),
    );
    made.extend(
        (0..MEASURES.len())
            .map(|measure| (ids::group_seconds(measure), Column::GroupSeconds(measure))),
    );
    made.extend((0..crate::second::COALITION_READINGS).map(|reading| {
        (
            ids::coalition_values(reading),
            Column::CoalitionValues(reading),
        )
    }));
    made.extend(each_column_id_names_the_column_it_was_made_for_summaries());

    let read: Vec<_> = made
        .iter()
        .map(|&(id, _)| (id, ids::column_of(id)))
        .collect();

    let expected: Vec<_> = made
        .iter()
        .map(|&(id, column)| (id, Some(column)))
        .collect();
    assert_eq!(read, expected);
    assert_eq!(ids::column_of(42 << 56), None);
}

/// The id and column of every summary: of each App and each group under each measure, of a
/// whole-Mac reading and of a line.
fn each_column_id_names_the_column_it_was_made_for_summaries() -> Vec<(u64, super::ids::Column)> {
    use super::ids::{self, Column};
    let mut made = Vec::new();
    for measure in 0..MEASURES.len() {
        made.push((ids::app_summary(measure), Column::AppSummary { measure }));
        made.push((
            ids::group_summary(measure),
            Column::GroupSummary { measure },
        ));
    }

    let reading = CPU_USER.reading;
    let code = Line::Power.code();
    made.push((
        ids::machine_summary(reading),
        Column::MachineSummary { reading },
    ));
    made.push((ids::line_summary(code), Column::LineSummary { code }));

    made
}

/// Rows whose first `passes_first` passes hand out `first`'s seconds and whose later passes
/// hand out `later`'s, as an open file changed between two passes of its seal would.
struct Changing<'file> {
    first: &'file DecodedFile,
    later: &'file DecodedFile,
    passes_first: usize,
    passes: usize,
}

impl super::encode::MinuteRows for Changing<'_> {
    fn pass(&mut self, visit: &mut impl crate::open_file::Visit) -> std::io::Result<()> {
        let file = if self.passes < self.passes_first {
            self.first
        } else {
            self.later
        };
        self.passes += 1;
        super::encode::DecodedRows(file).pass(visit)
    }
}

/// `open_minute(4, 3)` with process 2 absent from its second 1.
fn open_minute_without_a_row() -> DecodedFile {
    open_minute_with(4, 3, |offset, second| {
        if offset == 1 {
            second.processes.pop();
        }
    })
}

/// `open_minute(4, 3)` changed by `change`.
fn open_minute_changed(change: fn(&mut DecodedFile)) -> DecodedFile {
    let mut file = open_minute(4, 3);
    change(&mut file);
    file
}

/// Pushes `count` whole-Mac values of series of their own onto the file's last second.
fn values_pushed(file: &mut DecodedFile, count: u32) {
    for instance in 0..count {
        file.machine.push(MachineValue {
            series: Series {
                reading: 31,
                instance,
            },
            value: 1,
        });
    }
    let end = u32::try_from(file.machine.len()).unwrap();
    file.seconds.last_mut().unwrap().machine.end = end;
}

macro_rules! changed_between_passes_cases {
    ($($name:ident: $first:expr, $later:expr, $passes_first:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: an open file that changed between the read of its tables and a pass of
                // its seal fails the seal as an operating error, never a panic or a minute file
                // whose rows sit in another's place (docs/recording-format.md, How a seal
                // transposes).
                // Method: seal the tables of one file from passes that hand out another's
                // seconds after the first passes, and read the error.
                let first: DecodedFile = $first;
                let later: DecodedFile = $later;
                let mut rows = Changing {
                    first: &first,
                    later: &later,
                    passes_first: $passes_first,
                    passes: 0,
                };

                let sealed = MinuteEncoder::new().encode_passes(
                    &first.tables,
                    &mut rows,
                    9,
                    &mut Vec::new(),
                );

                assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            }
        )*
    };
}

/// Both exits take twelve bytes. The column length cannot distinguish them.
fn equal_length_exit(extended: bool) -> DecodedFile {
    let mut file = open_minute(1, 1);
    file.tables.processes[0].identity.unique_id = 0;
    file.tables.processes[0].program = None;
    file.seconds[0].events = 0..1;
    let bytes = [5, 0, 0, 1, 11, 2];
    let mut cursor = crate::varint::Cursor::new(&bytes);
    file.events.push(crate::open_file::DecodedEvent {
        exit: extended.then(|| crate::exit::ExitEvidence::read(&mut cursor).unwrap()),
        number: if extended { 1 } else { 1 << 42 },
        process: 0,
        kind: 3,
        coalition: 0,
        noticed: 1,
    });
    file
}

fn with_network_row(row: u32) -> DecodedFile {
    let mut file = open_minute(4, 3);
    file.network.push(crate::second::NetworkRow {
        row,
        ..crate::second::NetworkRow::default()
    });
    file
}

changed_between_passes_cases! {
    a_staging_pass_cannot_add_network_rows_after_the_census:
        open_minute(4, 3), with_network_row(3), 1;
    a_staging_pass_cannot_drop_network_rows_after_the_census:
        with_network_row(3), open_minute(4, 3), 1;
    a_staging_pass_cannot_move_a_network_reading_to_another_process:
        with_network_row(3), with_network_row(4), 1;
    a_pass_after_staging_cannot_move_a_network_reading_to_another_tick:
        with_network_row(3), with_network_row(6), 2;
    a_pass_after_staging_cannot_move_the_owner_of_a_network_reading:
        with_network_row(3), {
            let mut file = with_network_row(3);
            file.process_rows.swap(3, 4);
            file
        }, 2;
    a_pass_after_staging_cannot_change_a_network_measurement:
        with_network_row(3), {
            let mut file = with_network_row(3);
            file.network[0].bytes.other_rx = 1;
            file
        }, 2;
    the_last_pass_cannot_add_exit_evidence_to_a_six_field_event:
        equal_length_exit(false), equal_length_exit(true), 1;
    a_pass_naming_a_whole_mac_series_the_census_did_not_list_fails:
        open_minute(4, 3),
        open_minute_changed(|file| file.machine[0].series = Series { reading: 77, instance: 1 }),
        1;
    a_pass_holding_a_row_where_the_census_found_none_fails:
        open_minute_without_a_row(), open_minute(4, 3), 1;
    a_pass_of_the_apps_seconds_holding_a_row_where_the_census_found_none_fails:
        open_minute_without_a_row(), open_minute(4, 3), 2;
    a_pass_holding_a_row_of_a_process_past_the_tables_fails:
        open_minute(4, 3), open_minute_changed(|file| file.process_rows[0].process = 3), 1;
    a_pass_holding_a_row_of_a_coalition_past_the_tables_fails:
        open_minute(4, 3), open_minute_changed(|file| file.coalition_rows[0].coalition = 1), 1;
    a_census_of_a_row_of_a_process_past_the_tables_fails:
        open_minute(4, 3), open_minute_changed(|file| file.process_rows[0].process = 3), 0;
    a_census_of_a_coalition_past_the_tables_fails:
        open_minute(4, 3), open_minute_changed(|file| file.coalition_rows[0].coalition = 1), 0;
    a_census_of_a_second_of_more_values_than_its_list_holds_fails:
        open_minute(4, 3), open_minute_changed(|file| values_pushed(file, 20_481)), 0;
    a_pass_of_more_seconds_than_the_tables_fails:
        open_minute(4, 3), open_minute(5, 3), 1;
    a_pass_of_fewer_seconds_than_the_tables_fails:
        open_minute(4, 3), open_minute(3, 3), 1;
    a_census_of_fewer_seconds_than_the_tables_fails:
        open_minute(4, 3), open_minute(3, 3), 0;
    a_pass_of_a_second_of_another_tick_fails:
        open_minute(4, 3), open_minute_changed(|file| file.tables.ticks[1].tick = 99), 1;
}

/// A file that takes each write that ends within `limit` bytes and refuses any that passes it, as
/// a disk that fills there does.
struct FullAt {
    bytes: Vec<u8>,
    limit: u64,
}

impl crate::column::WriteAt for FullAt {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> std::io::Result<()> {
        let end = offset + u64::try_from(bytes.len()).unwrap();
        if end > self.limit {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        let end = usize::try_from(end).unwrap();
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[usize::try_from(offset).unwrap()..end].copy_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn a_seal_whose_events_meet_a_full_disk_fails_with_the_full_disk() {
    // Goal: a seal that fails as it writes the events, which the last pass writes as it reads
    // them, says the disk was full, as a seal that fails at any other column does, so the seal
    // is reported with its cause (coding-style.md, Errors and state).
    // Method: seal a minute of 60,000 events numbered at random, which compress to more than a
    // chunk, once to find where its events column starts, then to a file that refuses every
    // write past that offset.
    let open = open_minute_with(60, 3, |offset, second| {
        let identity = second.processes[0].identity;
        for event in 0..1_000 {
            second.events.push(SecondEvent {
                exit: None,
                number: (offset * 1_000 + event).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                kind: EventKind::Exec,
                identity,
                program: 0,
            });
        }
    });
    let whole = sealed(&open);
    let mut directory = crate::column::ColumnFile::new();
    directory
        .read(whole.as_slice(), super::MINUTE_MAGIC)
        .unwrap();
    let events_at = directory.entry(super::ids::EVENTS).unwrap().offset;
    let mut full = FullAt {
        bytes: Vec::new(),
        limit: u64::from(events_at),
    };

    let written = MinuteEncoder::new().encode(&open, 1_234, &mut full);

    assert_eq!(written.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
}

#[test]
fn a_seal_refuses_a_decoded_tick_with_one_event_too_many() {
    // Both ticks fit separately. Reassign the final event without changing the table.
    let mut open = open_minute_with(2, 1, |offset, second| {
        let numbers = if offset == 0 {
            1..=16_384
        } else {
            16_385..=16_385
        };
        for number in numbers {
            second.events.push(SecondEvent {
                exit: None,
                number,
                kind: EventKind::Exec,
                identity: second.processes[0].identity,
                program: 0,
            });
        }
    });
    open.seconds[0].events.end = 16_385;
    open.seconds[1].events.start = 16_385;

    assert_seal_refused(&open);
}

#[test]
fn a_seal_refuses_a_decoded_tick_with_one_coalition_too_many() {
    // Combine two ticks of distinct coalitions without changing any coalition's readings.
    let mut open = two_ticks_of_coalitions();
    open.seconds[0].coalitions.end = 28_385;
    open.seconds[1].coalitions.start = 28_385;

    assert_seal_refused(&open);
}

fn assert_seal_refused(open: &DecodedFile) {
    let mut bytes = Vec::new();
    let sealed = MinuteEncoder::new().encode(open, 1_234, &mut bytes);

    assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert!(bytes.is_empty());
}

#[test]
fn a_sealed_tick_past_the_reader_process_limit_is_refused() {
    // Exceed the tick limit by one row. Move every process to tick one.
    let open = open_minute_with(2, 14_193, |offset, second| {
        if offset == 1 {
            second.processes.pop().unwrap();
            for row in &mut second.processes {
                row.identity.unique_id += 14_193;
                row.identity.pid += 14_193;
            }
        }
    });

    assert_crowded_tick_refused(&open, super::ids::PROCESS_PRESENCE);
}

#[test]
fn a_sealed_tick_past_the_reader_coalition_limit_is_refused() {
    // Exceed the tick limit by one row. Move every coalition to tick one.
    let open = two_ticks_of_coalitions();

    assert_crowded_tick_refused(&open, super::ids::COALITION_PRESENCE);
}

fn two_ticks_of_coalitions() -> DecodedFile {
    open_minute_with(2, 1, |offset, second| {
        second.coalitions.clear();
        let owners = if offset == 0 {
            1..=14_193
        } else {
            14_194..=28_385
        };
        for coalition in owners {
            second.coalitions.push(SecondCoalition {
                coalition,
                program: PROGRAM_UNREAD,
                usage: Usage::read([0; crate::second::COALITION_READINGS]),
            });
        }
    })
}

fn assert_crowded_tick_refused(open: &DecodedFile, presence: u64) {
    let mut columns = columns_of(&sealed(open), super::MINUTE_MAGIC);
    let column = columns
        .0
        .iter_mut()
        .find(|column| column.id == presence)
        .unwrap();
    // Each owner has one row. Change only which tick it belongs to.
    assert_eq!(column.count, 2 * 28_385);
    column.bytes = [1, 0].repeat(28_385);
    let bytes = crate::test_files::columns_written(&columns, super::MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(crate::ReadError::Refused)));
}

#[test]
fn a_sealed_tick_past_the_reader_event_limit_is_refused() {
    // Keep the per-tick bound even within the file limit. Give one tick an extra
    // exec with valid framing, increasing event numbers and fresh checksums.
    let open = open_minute_with(1, 1, |_, _| {});
    let mut columns = columns_of(&sealed(&open), super::MINUTE_MAGIC);
    let events = columns
        .0
        .iter_mut()
        .find(|column| column.id == super::ids::EVENTS)
        .unwrap();
    // Signed varints for tick change, number change, process change, exec, coalition, notice.
    events.bytes = [0, 2, 0, 4, 0, 0].repeat(16_385);
    events.count = 6 * 16_385;
    let bytes = crate::test_files::columns_written(&columns, super::MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(crate::ReadError::Refused)));
}

/// A single event column in the extended form, with fresh directory and column CRCs.
fn minute_with_exit(length: u8) -> Vec<u8> {
    let open = open_minute_with(1, 1, |_, second| {
        second.processes[0].identity.unique_id = 9;
        second.processes[0].identity.start_awake_ns = 7;
    });
    let mut columns = columns_of(&sealed(&open), super::MINUTE_MAGIC);
    let events = columns
        .0
        .iter_mut()
        .find(|column| column.id == super::ids::EVENTS)
        .unwrap();
    events.form = 3;
    events.count = 6;
    events.bytes = vec![
        0, 2, 0, 8, 0, 2, length, 3, 9, 4, 8, 1, 0, 12, 0, 200, 1, 100, 7, 0, 1, 1,
    ];

    crate::test_files::columns_written(&columns, super::MINUTE_MAGIC).unwrap()
}

#[test]
fn an_extended_minute_keeps_lifetime_cpu_separate_from_changes() {
    // Goal: a final measurement cannot become a change on the same tick.
    // Method: decode a literal extended exit beside a row with zero CPU.
    let bytes = minute_with_exit(15);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut file = DecodedFile::new();

    minute.decode_whole(bytes.as_slice(), &mut file).unwrap();

    assert_eq!(file.events[0].kind, 3);
    assert_eq!(
        file.events[0].exit.unwrap().cpu,
        crate::exit::ExitCPU::Verified(crate::exit::FinalCPU {
            user_ns: Some(200),
            system_ns: Some(100),
            start_awake_ns: Some(7),
        })
    );
    assert_eq!(file.process_rows[0].usage.values[USER_NS], 0);
}

#[test]
fn a_minute_refuses_an_exit_past_the_end_of_its_column() {
    // Goal: a checksum alone does not validate the exit's length.
    // Method: ask for one byte more than the column holds.
    let bytes = minute_with_exit(16);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut file = DecodedFile::new();

    let result = minute.decode_whole(bytes.as_slice(), &mut file);

    assert!(matches!(result, Err(crate::ReadError::Refused)));
    assert!(file.events.is_empty());
}

#[cfg(feature = "capacity")]
mod capacity;

#[test]
fn the_seal_rechecks_the_process_table_against_the_exit() {
    // Goal: a replay with unchanged ticks cannot move the exit to another process.
    // Method: retain the measured exit but supply a table with a different creation.
    let bytes = minute_with_exit(15);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut file = DecodedFile::new();
    minute.decode_whole(bytes.as_slice(), &mut file).unwrap();
    file.tables.processes[0].identity.unique_id = 8;

    let result = MinuteEncoder::new().encode(&file, 1_234, &mut Vec::new());

    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn a_process_found_already_exited_cannot_have_a_verified_watch() {
    // Goal: a watch never installed cannot witness the exit.
    // Method: change the notice of a measured exit while keeping its payload.
    let bytes = minute_with_exit(15);
    let mut columns = columns_of(&bytes, super::MINUTE_MAGIC);
    let events = columns
        .0
        .iter_mut()
        .find(|column| column.id == super::ids::EVENTS)
        .unwrap();
    events.bytes[5] = 4;
    let bytes = crate::test_files::columns_written(&columns, super::MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(crate::ReadError::Refused)));
}

#[test]
fn a_minute_refuses_an_unknown_event_kind() {
    // Goal: the sealed reader accepts only the kinds an open file can carry.
    // Method: write an otherwise intact event with a kind outside the format.
    let open = open_minute(12, 3);
    let bytes = with_column_values(
        &sealed(&open),
        super::ids::EVENTS,
        |fields| fields[3] = crate::varint::zigzag(5),
        |count| count,
    );
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(crate::ReadError::Refused)));
}

#[test]
fn a_frames_column_read_whole_is_refused_before_any_read_or_allocation() {
    // Goal: a minute file that names a frames column where a reader wants a whole column, such as
    // its App table, is refused before the reader sizes a buffer to the column or reads it, since
    // a frames column's bounds are far wider than one buffer's.
    // Method: write a minute of one App table stored as a frames column that ends past the first
    // read, and count the reads and allocations of reading that column whole.
    let valid = sealed(&open_minute(1, 1));
    let (_, fields) = columns_of(&valid, super::MINUTE_MAGIC);
    let frames = crate::test_files::Column {
        id: super::ids::APPS,
        form: crate::column::FORM_SIGNED,
        count: 1,
        bytes: vec![0; FIRST_READ_BYTES],
        frames: Some(1),
    };
    let crafted =
        crate::test_files::columns_written(&(vec![frames], fields), super::MINUTE_MAGIC).unwrap();
    let (mut minute, source) = read_counted(&crafted);
    let entry = *minute.columns().entry(super::ids::APPS).unwrap();
    assert_eq!(entry.stored, crate::column::STORED_FRAMES);
    assert!(
        u64::from(entry.offset) + u64::from(entry.stored_bytes)
            > u64::try_from(FIRST_READ_BYTES).unwrap()
    );

    let mut refused = false;
    let calls = allocator_calls_in(|| {
        refused = matches!(
            minute.column(&source, super::ids::APPS),
            Err(crate::ReadError::Refused)
        );
    });

    assert!(refused);
    assert_eq!(calls, 0);
    assert_eq!(source.reads.get(), 0);
}
