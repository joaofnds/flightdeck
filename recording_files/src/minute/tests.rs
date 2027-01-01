use std::cell::Cell;
use std::sync::LazyLock;

use model::programs::Program;

use super::{MinuteEncoder, MinuteFile};
use crate::ReadError;
use crate::allocator_count::allocator_calls_in;
use crate::bounds::FIRST_READ_BYTES;
use crate::column::FORM_CODES;
use crate::held_minute::HeldMinute;
use crate::machine::{Kind, code};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::second::{
    Absence, Attribution, COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES,
    COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES, COALITION_READINGS, EventKind,
    Label, MachineValue, PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity, ProgramUnavailable,
    RESIDENT_BYTES, Second, SecondCoalition, SecondEvent, SecondProcess, Series, THREADS, Tick,
    USER_NS, Usage,
};
use crate::summary::{AppSecond, MEASURES, Measure};
use crate::test_files::{FACTS_TWO_LEVELS, ReadsCounted, columns_of, minute_with_codes};

mod coalition_memory;
mod external_network;
mod fastest;
mod groups;
mod hour;
mod network;
mod older;

const MINUTE: u64 = 29_000_000;
const MINUTE_NS: u64 = MINUTE * 60_000_000_000;
const CPU_USER: Series = Series {
    reading: 30,
    instance: 3,
};
/// The system's power, a float reading.
const POWER: u16 = 2;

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
        usage: coalition_usage(offset),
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

/// What `second_at`'s coalition has in the second at `offset`.
fn coalition_usage(offset: u64) -> Usage<COALITION_READINGS> {
    let mut values = [0; COALITION_READINGS];
    values[COALITION_CPU_NS] = offset * 7;
    values[COALITION_FASTEST_NS] = offset * 3;
    values[COALITION_FOOTPRINT_BYTES] = 81_920;
    values[COALITION_NETWORK_RECEIVED_BYTES] = offset * 900;
    values[COALITION_NETWORK_SENT_BYTES] = offset * 11;
    Usage::read(values.map(|value| i64::try_from(value).unwrap()))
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

/// A second of an App with one process that read `usage`, under `measure`.
fn member_second(usage: &Usage<PROCESS_READINGS>, measure: Measure) -> AppSecond {
    let mut second = AppSecond::default();
    super::member_add(&mut second, usage, Attribution::App, measure).unwrap();
    second
}

/// What an App's second reads under the measure `name` of one process that withholds that for
/// `absence`.
fn second_withheld(name: &str, absence: Absence) -> AppSecond {
    let measure = *MEASURES
        .iter()
        .find(|measure| measure.name == name)
        .unwrap();
    let mut usage = Usage::read([1; PROCESS_READINGS]);
    for &reading in measure.readings {
        usage.withhold(reading, absence);
    }
    member_second(&usage, measure)
}

#[test]
fn a_process_gone_at_the_tick_is_known_to_hold_no_memory() {
    // Goal: an App whose compiler ended reads its memory whole, not as at least so much.
    // Method: withhold the footprint as gone, and then as refused, which leaves it unknown.
    let second = |known, unknown| AppSecond {
        known,
        unknown,
        ..AppSecond::default()
    };

    assert_eq!(
        second_withheld("footprint_bytes", Absence::Gone),
        second(1, 0)
    );
    assert_eq!(
        second_withheld("footprint_bytes", Absence::Refused),
        second(0, 1)
    );
}

#[test]
fn a_process_gone_at_the_tick_leaves_what_it_used_unknown() {
    // Goal: work nobody read never looks like none.
    // Method: withhold the CPU time as gone.
    assert_eq!(1, second_withheld("cpu_ns", Absence::Gone).unknown);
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
                    [
                        offset,
                        coalition,
                        offset * coalition,
                        0,
                        1,
                        2,
                        3,
                        4,
                        5,
                        coalition,
                        16_384 * (1 + (offset + coalition) % 5),
                        offset * 1_400,
                        coalition * 60,
                    ]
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
                // many passes its staging takes, though in the order the minute file keeps.
                // Method: seal the minute and compare the whole minute read back with the open
                // file read back.
                let open: DecodedFile = $open;
                let bytes = sealed(&open);
                let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
                let mut read = DecodedFile::new();

                minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

                let held = HeldMinute::of(&read);
                assert_eq!(held, HeldMinute::of(&open));
                assert_eq!(
                    held.header,
                    ([9; 16], 4, MINUTE, 77, 12, FACTS_TWO_LEVELS.clone())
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
    a_sealed_minute_keeps_what_started_each_process:
        open_minute_with(12, 5, |offset, second| {
            // One starts the others through a program no process of the minute runs, and nothing
            // says who started the last.
            let first = if offset < 2 { 12 } else { 3 };
            second.starters.extend([first, 13, 13, 0, PROGRAM_UNREAD]);
        });
    a_sealed_minute_whose_apps_seconds_take_several_passes_reads_back_as_its_open_file_held_it:
        open_minute_of_many_apps();
    a_sealed_minute_of_every_whole_mac_reading_reads_back_as_its_open_file_held_it:
        open_minute_of_lines();
}

/// Checks that a minute of one coalition, of the first of three programs, is refused with the
/// codes of its coalition table changed by `edit`.
fn refuses_coalitions(edit: impl FnOnce(&mut Vec<u64>)) {
    let open = open_minute_with(1, 3, |_offset, second| second.coalitions[0].program = 1);
    let bytes = minute_with_codes(&sealed(&open), super::ids::COALITIONS, |codes| {
        assert_eq!(codes[..], [crate::varint::zigzag(5), 2]);
        edit(codes);
    });
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let read = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert_eq!(read, Err(ReadError::Refused));
}

#[test]
fn a_coalition_program_outside_the_program_table_is_refused() {
    // Goal: no index of a damaged minute reaches past its program table.
    // Method: give the coalition a program one past the last.
    refuses_coalitions(|codes| codes[1] = 4);
}

#[test]
fn a_coalition_table_of_fewer_coalitions_than_the_rows_is_refused() {
    // Goal: every coalition with a row says whether it names a program.
    // Method: write the table empty.
    refuses_coalitions(Vec::clear);
}

#[test]
fn a_coalition_table_followed_by_another_code_is_refused() {
    // Goal: a reader takes no table that does not end with a whole coalition.
    // Method: write one code too many.
    refuses_coalitions(|codes| codes.push(0));
}

/// Checks that a minute of three processes, one of which the second program started, is refused
/// with the codes of what started each of them changed by `edit`.
fn refuses_starters(edit: impl FnOnce(&mut Vec<u64>)) {
    let open = open_minute_with(1, 3, |_offset, second| {
        second.starters.extend([1, PROGRAM_UNREAD, PROGRAM_UNREAD]);
    });
    let bytes = minute_with_codes(&sealed(&open), super::ids::STARTERS, |codes| {
        assert_eq!(codes[..], [2, 0, 0]);
        edit(codes);
    });
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let read = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert_eq!(read, Err(ReadError::Refused));
}

#[test]
fn a_starter_outside_the_program_table_is_refused() {
    // Goal: no index of a damaged minute reaches past its program table.
    // Method: give the starter a program one past the last.
    refuses_starters(|codes| codes[0] = 4);
}

#[test]
fn a_minute_that_says_the_starters_of_fewer_processes_than_it_holds_is_refused() {
    // Goal: no process takes the starter of another.
    // Method: leave the last process out.
    refuses_starters(|codes| {
        codes.pop();
    });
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
}

#[test]
fn a_whole_mac_column_whose_id_this_build_does_not_make_names_no_series() {
    // Goal: two column ids that differ only in bits no series sets would read as one series held
    // twice, which a line would count twice, so a read takes only the ids this build makes.
    // Method: seal a minute, write it again with a copy of the CPU's column under its id with bit
    // 48 set, and compare the whole-Mac values of both files' seconds.
    use super::{MINUTE_MAGIC, ids};
    use crate::test_files::{columns_of, columns_written};
    let bytes = sealed(&open_minute(4, 3));
    let (mut columns, fields) = columns_of(&bytes, MINUTE_MAGIC);
    let cpu = ids::machine(CPU_USER.reading);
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
    // read keeps no value of a reading whose column fails its checks, keeps the values
    // of the readings beside it, and names the reading it left out (TASK-224 AC #9). Method:
    // seal a minute of CPU 3's and CPU 4's user ticks and the power reading, write it again
    // with a byte past the values of the user ticks' column, whose CRC still matches, and decode
    // the whole-Mac values of both readings.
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
        .find(|column| column.id == ids::machine(CPU_USER.reading))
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
    // byte past the values of the user ticks' column, whose CRC still matches, and decode the power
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
        .find(|column| column.id == ids::machine(CPU_USER.reading))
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
    // read past the file's first, however many readings it draws.
    // Method: seal a minute of 60 seconds and 250 more series of each of four readings of the
    // CPUs, values that change every second, so several of its columns lie past the file's first
    // read, and count the reads a read of those readings makes after that first read.
    use super::ids;
    let readings = [30, 31, 32, 33];
    let bytes = sealed(&open_minute_with(60, 3, |offset, second| {
        for (reading, instance) in readings
            .into_iter()
            .flat_map(|reading| (4..254).map(move |instance| (reading, instance)))
        {
            let place = u64::from(reading) * 1_000 + u64::from(instance);
            second.machine.push(MachineValue {
                series: Series { reading, instance },
                value: i64::try_from((offset * 2_654_435_761 + place) % 1_000_003).unwrap(),
            });
        }
    }));
    let (mut minute, source) = read_counted(&bytes);
    let machine = |id| matches!(ids::column_of(id), Some(ids::Column::Machine(_)));
    assert!(past_first_read(&minute, machine) > 1);

    minute
        .decode_machine(&source, &mut DecodedFile::new(), &readings)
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
    // Goal: sealing every whole-Mac reading may not allocate (coding-style.md, Memory).
    // Method: count the allocator's calls over a seal of the minute of lines.
    let open = open_minute_of_lines();
    let mut encoder = MinuteEncoder::new();
    let mut bytes = vec![0_u8; 64 << 20];

    let calls = allocator_calls_in(|| {
        encoder.encode(&open, 9, &mut bytes).unwrap();
    });

    assert_eq!(calls, 0);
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
                let absence = if crate::second::process_gauge(reading) {
                    Absence::Gone
                } else {
                    Absence::ExitUnknown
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
fn rows_that_withhold_alike_take_one_code_each_after_the_first() {
    // Goal: a process that never reads, as one macOS refuses, costs next to nothing, since its
    // rows say in one small code that they withhold what a row before them did.
    // Method: seal a minute whose rows withhold in five ways, four of them once and one in eleven
    // rows, and count the codes of the column of what the rows withhold: one a row and one more
    // for each way.
    use super::{RowKind, ids};
    let open = open_minute_withholding();

    let bytes = sealed(&open);

    let minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let statuses = ids::row_statuses(RowKind::Process);
    let codes = minute.columns.entry(statuses).unwrap().value_count;
    assert_eq!(open.process_rows.len(), 48);
    assert_eq!(codes, 48 + 5);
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

/// What a read of `open_minute(4, 3)` sealed makes of it where its column of CPU time says it
/// keeps its values as `layout` does and holds `code` first.
fn cpu_time_read_with(layout: [u64; 2], code: u64) -> Result<(), ReadError> {
    let valid = sealed(&open_minute(4, 3));
    let id = super::ids::row_values(super::RowKind::Process, USER_NS);
    let bytes = minute_with_codes(&valid, id, |codes| {
        codes[..3].copy_from_slice(&[layout[0], layout[1], code]);
    });
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new())
}

#[test]
fn a_counter_below_zero_is_refused() {
    // Goal: no file makes a chart draw a rate below zero, since no count of a process ever falls.
    // Method: read a minute whose first CPU time is one nanosecond, and then minus one, as a
    // value of its own and as a change from the one before.
    let plain = cpu_time_read_with([0, 1], 1);
    let below_zero = cpu_time_read_with([0, 1], u64::MAX);
    let fallen = cpu_time_read_with([1, 1], crate::varint::zigzag(-1));

    assert_eq!(plain, Ok(()));
    assert_eq!(below_zero, Err(ReadError::Refused));
    assert_eq!(fallen, Err(ReadError::Refused));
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

/// The ids of the columns of codes `bytes`, a minute file, holds.
fn columns_of_codes(bytes: &[u8]) -> Vec<u64> {
    (columns_of(bytes, super::MINUTE_MAGIC).0.iter())
        .filter(|column| column.form == FORM_CODES)
        .map(|column| column.id)
        .collect()
}

/// Reads all of the minute file `bytes`: the minute as its open file held it, and what each
/// process group read under each measure.
fn all_read(bytes: &[u8]) -> Result<(), ReadError> {
    let mut minute = MinuteFile::read(bytes)?;
    minute.decode_whole(bytes, &mut DecodedFile::new())?;
    let apps = minute.apps(bytes)?.len();
    let groups = minute.groups(bytes, apps)?.len();
    for measure in 0..MEASURES.len() {
        minute.group_seconds_each(bytes, (measure, groups), 0..groups, |_, _, _| Ok(()))?;
    }
    Ok(())
}

/// The columns of `open_minute_withholding` sealed that `edit` leaves readable.
fn columns_read_after(edit: fn(&mut Vec<u64>)) -> Vec<u64> {
    let valid = sealed(&open_minute_withholding());
    let ids = columns_of_codes(&valid);
    assert!(ids.len() > 40);
    ids.into_iter()
        .filter(|&id| all_read(&minute_with_codes(&valid, id, edit)).is_ok())
        .collect()
}

#[test]
fn a_minute_rewritten_unchanged_reads() {
    // Goal: the damage below fails a read on its damage alone, since rewriting a column as it was
    // keeps a minute that reads.
    // Method: rewrite each column of codes of a minute as it was and read the minute each time.
    let valid = sealed(&open_minute_withholding());

    assert_eq!(columns_read_after(|_| {}), columns_of_codes(&valid));
}

#[test]
fn a_column_of_one_code_too_many_is_refused() {
    // Goal: a reader takes no column that says more than its minute holds, so a damaged count
    // never moves a reading to another row.
    // Method: add a code of nothing to each column of codes of a minute and read it each time.
    assert_eq!(columns_read_after(|codes| codes.push(0)), []);
}

#[test]
fn a_column_of_one_code_too_few_is_refused() {
    // Goal: a reader takes no column that says less than its minute holds.
    // Method: take the last code of each column of codes of a minute and read it each time.
    let taken = |codes: &mut Vec<u64>| assert!(codes.pop().is_some());

    assert_eq!(columns_read_after(taken), []);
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

    assert_eq!(HeldMinute::of(&read), HeldMinute::of(&open));
}

/// The length and CRC32C of each chunked seal. The adjacent test compares both seal paths.
const SEALED: [(&str, usize, u32); 6] = [
    ("sixty seconds of twelve processes", 7_797, 4_147_512_011),
    ("withheld readings", 3_122, 966_050_942),
    ("400 whole-Mac series a second", 7_923, 4_055_944_939),
    ("sixty seconds of 2,000 processes", 333_016, 2_080_093_357),
    ("1,200 Apps", 101_446, 812_880_055),
    ("every line of a full second", 11_049, 2_569_253_844),
];

#[test]
fn the_chunked_seal_keeps_the_pinned_encoding_of_each_minute() {
    // Goal: a change to the seal's output must be noticed, even in an optional column.
    // Method: seal the open files the other seal tests use, one of 2,000 processes, whose
    // readings take five passes over the open file, one of 1,200 Apps, whose summaries take two,
    // and one of every line, and compare each file's length and CRC32C with those pinned.
    let mut opens = [
        open_minute(60, 12),
        open_minute_withholding(),
        open_minute_of_series(60, 10, 400),
        open_minute(60, 2_000),
        open_minute_of_apps(1_200),
        open_minute_of_lines(),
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
fn each_column_id_names_the_column_it_was_made_for() {
    // Goal: a tool that reads a minute file's directory names each column by the id the encoder
    // gave it, so a change to how ids are laid out cannot name a column wrongly.
    // Method: read back the id of every kind of column and an id no column has.
    use super::ids::{self, Column};
    use super::{RowKind, RowKind::Coalition, RowKind::Process};
    let mut made = vec![
        (ids::SECONDS, Column::Seconds),
        (ids::LABELS, Column::Labels),
        (ids::PROCESS_NETWORK, Column::ProcessNetwork),
        (ids::GROUP_NAMES, Column::GroupNames),
        (ids::GROUP_MEMBERS, Column::GroupMembers),
        (ids::PROCESSES, Column::Processes),
        (ids::EVENTS, Column::Events),
        (ids::EXITS, Column::Exits),
        (ids::COALITIONS, Column::Coalitions),
        (ids::machine(30), Column::Machine(30)),
        (ids::machine(u16::MAX), Column::Machine(u16::MAX)),
    ];
    for kind in [Process, Coalition] {
        made.push((ids::row_seconds(kind), Column::RowSeconds(kind)));
        made.push((ids::row_statuses(kind), Column::RowStatuses(kind)));
    }
    let values = |kind: RowKind, readings: usize| {
        (0..readings).map(move |reading| {
            let id = ids::row_values(kind, reading);
            (id, Column::RowValues(kind, reading))
        })
    };
    made.extend(values(Process, PROCESS_READINGS));
    made.extend(values(Coalition, COALITION_READINGS));
    made.extend(
        (0..MEASURES.len()).map(|measure| (ids::group_sums(measure), Column::GroupSums(measure))),
    );

    let read: Vec<_> = made
        .iter()
        .map(|&(id, _)| (id, ids::column_of(id)))
        .collect();

    let expected: Vec<_> = made
        .iter()
        .map(|&(id, column)| (id, Some(column)))
        .collect();
    let distinct: std::collections::BTreeSet<u64> = made.iter().map(|&(id, _)| id).collect();
    assert_eq!(read, expected);
    assert_eq!(distinct.len(), made.len());
    assert_eq!(ids::column_of(42 << 56), None);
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

/// One exit more than a seal keeps from its census, so it reads the minute again for them.
const EXITS_READ_AGAIN: usize = crate::bounds::SECOND_EVENTS_MAX + 1;

/// `open_minute(4, 3)` whose third process, which nobody named, exits `count` times, once in its
/// third second and the others in its last, with the evidence of each where `extended`.
fn open_minute_of_exits(count: usize, extended: bool) -> DecodedFile {
    let mut file = open_minute(4, 3);
    file.tables.processes[2].identity.unique_id = 0;
    file.tables.processes[2].program = None;
    file.seconds[2].events = 0..1;
    file.seconds[3].events = 1..u32::try_from(count).unwrap();
    let bytes = [5, 0, 0, 1, 11, 2];
    let mut cursor = crate::varint::Cursor::new(&bytes);
    let evidence = crate::exit::ExitEvidence::read(&mut cursor).unwrap();
    for number in (1..).take(count) {
        file.events.push(crate::open_file::DecodedEvent {
            exit: extended.then_some(evidence),
            number,
            process: 2,
            kind: 3,
            coalition: 0,
            noticed: 1,
        });
    }
    file
}

/// A minute of exits its seal reads again for, whose row `row` has traffic.
fn with_network_row(row: u32) -> DecodedFile {
    let mut file = open_minute_of_exits(EXITS_READ_AGAIN, true);
    file.network.push(crate::second::NetworkRow {
        row,
        ..crate::second::NetworkRow::default()
    });
    file
}

/// How often a seal of `file` reads its seconds, by an encoder that sealed it once before.
fn passes_of(file: &DecodedFile) -> usize {
    let mut encoder = MinuteEncoder::new();
    encoder.encode(file, 9, &mut Vec::new()).unwrap();
    let mut rows = Changing {
        first: file,
        later: file,
        passes_first: 0,
        passes: 0,
    };

    encoder
        .encode_passes(&file.tables, &mut rows, 9, &mut Vec::new())
        .unwrap();

    rows.passes
}

macro_rules! exits_kept_cases {
    ($($name:ident: $count:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: the evidence of a minute's exits costs a seal no read of the open file, as
                // far as its room goes, and the room is empty again for the next minute.
                // Method: count the passes over one minute with and without that evidence.
                let with_evidence = passes_of(&open_minute_of_exits($count, true));

                let without = passes_of(&open_minute_of_exits($count, false));
                assert_eq!(with_evidence, without);
            }
        )*
    };
}

exits_kept_cases! {
    a_seal_reads_a_minute_no_more_for_a_few_exits: 2;
    a_seal_reads_a_minute_no_more_for_as_many_exits_as_it_keeps: EXITS_READ_AGAIN - 1;
}

changed_between_passes_cases! {
    a_staging_pass_cannot_add_network_rows_after_the_census:
        open_minute_of_exits(EXITS_READ_AGAIN, true), with_network_row(3), 1;
    a_staging_pass_cannot_drop_network_rows_after_the_census:
        with_network_row(3), open_minute_of_exits(EXITS_READ_AGAIN, true), 1;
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
    the_last_pass_cannot_lose_the_evidence_of_an_exit_the_census_counted:
        open_minute_of_exits(EXITS_READ_AGAIN, true),
        open_minute_of_exits(EXITS_READ_AGAIN, false),
        1;
    a_pass_naming_a_whole_mac_series_the_census_did_not_list_fails:
        open_minute(4, 3),
        open_minute_changed(|file| file.machine[0].series = Series { reading: 77, instance: 1 }),
        1;
    a_pass_holding_a_row_where_the_census_found_none_fails:
        open_minute_without_a_row(), open_minute(4, 3), 1;
    a_later_staging_pass_holding_a_row_where_the_census_found_none_fails:
        open_minute_with(60, 2_000, |offset, second| {
            if offset == 1 {
                second.processes.pop();
            }
        }),
        open_minute(60, 2_000), 2;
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

/// The evidence of an exit of `identity` whose measured CPU time no compression shortens.
fn evidence_at_random(identity: &ProcessIdentity, number: u64) -> crate::exit::ExitEvidence {
    use crate::exit::{ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPU, Image};
    let measured = number.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    ExitEvidence {
        watched_unique_id: std::num::NonZeroU64::new(identity.unique_id),
        pid_version: Some(identity.pid_version),
        parent: None,
        exit_awake_ns: Err(ExitTimeUnavailable::Overflow),
        cpu: ExitCPU::Verified(FinalCPU {
            user_ns: Some(measured),
            system_ns: Some(measured.rotate_left(32)),
            start_awake_ns: Some(identity.start_awake_ns),
        }),
        image: Ok(Image {
            first_tick: 1,
            last_tick: 1,
        }),
    }
}

/// The evidence of the exits of `file`, by the second and the process of each, in the order they
/// came.
fn exits_by_process(
    file: &DecodedFile,
) -> std::collections::BTreeMap<(usize, u64), Vec<Option<crate::exit::ExitEvidence>>> {
    let mut exits = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (second, rows) in file.seconds.iter().enumerate() {
        let events = usize::try_from(rows.events.start).unwrap()..;
        let count = usize::try_from(rows.events.end - rows.events.start).unwrap();
        for event in file.events[events].iter().take(count) {
            let process = usize::try_from(event.process).unwrap();
            let unique_id = file.tables.processes[process].identity.unique_id;
            let of_process = exits.entry((second, unique_id)).or_default();
            of_process.push(event.exit);
        }
    }
    exits
}

/// A minute of four seconds whose three processes exit in turn out of their order, `exits` times in
/// each second. In each second macOS told nothing of one process.
fn minute_of_exits_at_random(exits: [u64; 4]) -> DecodedFile {
    open_minute_with(4, 3, |offset, second| {
        let identities = [2, 0, 1].map(|process: usize| second.processes[process].identity);
        let offset_index = usize::try_from(offset).unwrap();
        let untold = identities[offset_index % 3];
        for (exit, identity) in (1..=exits[offset_index]).zip(identities.into_iter().cycle()) {
            let number = offset * 10_000 + exit;
            let told = identity != untold;
            second.events.push(SecondEvent {
                exit: told.then(|| evidence_at_random(&identity, number)),
                number,
                kind: EventKind::Exit(crate::second::ExitNoticed::OnExit),
                identity,
                program: 0,
            });
        }
    })
}

/// Seals a minute of `exits` after a smaller one through one encoder, compares what reads back, and
/// seals that again, which holds the exits in the file's order, to compare the bytes.
fn exits_read_back(exits: [u64; 4]) {
    let open = minute_of_exits_at_random(exits);
    let mut encoder = MinuteEncoder::new();
    let before = minute_of_exits_at_random([5; 4]);
    encoder.encode(&before, 1, &mut Vec::new()).unwrap();
    let mut sealed = Vec::new();

    encoder.encode(&open, 2, &mut sealed).unwrap();

    let mut file = DecodedFile::new();
    let mut read = MinuteFile::read(sealed.as_slice()).unwrap();
    read.decode_whole(sealed.as_slice(), &mut file).unwrap();
    let same = exits_by_process(&file) == exits_by_process(&open);
    assert!(same, "an exit reads back as another");
    let mut again = Vec::new();
    encoder.encode(&file, 2, &mut again).unwrap();
    assert!(
        again == sealed,
        "the order the exits came in changed the file"
    );
}

macro_rules! exits_read_back_cases {
    ($($name:ident: $exits:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: what macOS told of an exit reaches the file beside its own process, in the
                // file's order, whether the seal kept it or read the minute again. Method: seal
                // and read back a minute of this many exits a second, two in three of them told.
                exits_read_back($exits);
            }
        )*
    };
}

/// Two thirds of them in each of four seconds are the most exits a seal keeps.
const EXITS_A_SECOND: u64 = 7_776;
const _: () = assert!(EXITS_A_SECOND * 8 / 3 == 20_736 && EXITS_READ_AGAIN == 20_737);

exits_read_back_cases! {
    a_few_exits_read_back_with_their_own_processes: [6; 4];
    as_many_exits_as_a_seal_keeps_read_back_with_their_own_processes: [EXITS_A_SECOND; 4];
    one_exit_more_than_a_seal_keeps_reads_back_with_its_own_process:
        [EXITS_A_SECOND, EXITS_A_SECOND + 1, EXITS_A_SECOND, EXITS_A_SECOND];
}

#[test]
fn a_seal_whose_exits_meet_a_full_disk_fails_with_the_full_disk() {
    // Goal: a seal that fails as it writes the evidence of the exits, which a pass writes as it
    // reads them, says the disk was full, as a seal that fails at any other column does, so the
    // seal is reported with its cause (coding-style.md, Errors and state).
    // Method: seal a minute of 60,000 exits whose evidence compresses to more than a chunk, once
    // to find where that column starts, then to a file that refuses every write past that offset.
    let open = open_minute_with(60, 3, |offset, second| {
        let identity = second.processes[0].identity;
        for event in 0..1_000 {
            let number = offset * 1_000 + event;
            second.events.push(SecondEvent {
                exit: Some(evidence_at_random(&identity, number)),
                number,
                kind: EventKind::Exit(crate::second::ExitNoticed::OnExit),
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
    let exits = directory.entry(super::ids::EXITS).unwrap();
    assert!(exits.stored_bytes > 512 * 1_024);
    let mut full = FullAt {
        bytes: Vec::new(),
        limit: u64::from(exits.offset),
    };

    let written = MinuteEncoder::new().encode(&open, 1_234, &mut full);

    assert_eq!(written.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
}

#[test]
fn a_seal_refuses_a_decoded_tick_with_one_event_too_many() {
    // Both ticks fit separately. Reassign the final event without changing the table.
    let mut open = open_minute_with(2, 1, |offset, second| {
        let numbers = if offset == 0 {
            1..=20_736
        } else {
            20_737..=20_737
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
    open.seconds[0].events.end = 20_737;
    open.seconds[1].events.start = 20_737;

    assert_seal_refused(&open);
}

#[test]
fn a_seal_refuses_a_decoded_tick_with_one_coalition_too_many() {
    // Combine two ticks of distinct coalitions without changing any coalition's readings.
    let mut open = two_ticks_of_coalitions();
    open.seconds[0].coalitions.end = 32_737;
    open.seconds[1].coalitions.start = 32_737;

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
    let open = open_minute_with(2, 16_369, |offset, second| {
        if offset == 1 {
            second.processes.pop().unwrap();
            for row in &mut second.processes {
                row.identity.unique_id += 16_369;
                row.identity.pid += 16_369;
            }
        }
    });

    assert_crowded_tick_refused(&open, super::RowKind::Process);
}

#[test]
fn a_sealed_tick_past_the_reader_coalition_limit_is_refused() {
    // Exceed the tick limit by one row. Move every coalition to tick one.
    let open = two_ticks_of_coalitions();

    assert_crowded_tick_refused(&open, super::RowKind::Coalition);
}

fn two_ticks_of_coalitions() -> DecodedFile {
    open_minute_with(2, 1, |offset, second| {
        second.coalitions.clear();
        let owners = if offset == 0 {
            1..=16_369
        } else {
            16_370..=32_737
        };
        for coalition in owners {
            second.coalitions.push(SecondCoalition {
                coalition,
                program: PROGRAM_UNREAD,
                usage: Usage::read([0; COALITION_READINGS]),
            });
        }
    })
}

fn assert_crowded_tick_refused(open: &DecodedFile, kind: super::RowKind) {
    let bytes = minute_with_codes(&sealed(open), super::ids::row_seconds(kind), |codes| {
        // Each owner has one row, so its codes are its first second and how many come after.
        // Change only which second each owner's row is in.
        let owners = codes.len() / 4;
        assert_eq!(owners, 32_737);
        codes[..owners * 2].fill(1);
    });
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(ReadError::Refused)));
}

#[test]
fn a_sealed_tick_past_the_reader_event_limit_is_refused() {
    // Goal: the reader keeps the bound of one second even where the file keeps its own.
    // Method: give the only second of a minute a list of one exec more than a second holds, all of
    // one process.
    let execs: usize = 20_737;
    let bytes = minute_with_codes(&sealed(&open_minute(1, 1)), super::ids::EVENTS, |codes| {
        assert_eq!(codes[..], [0]);
        let count = u64::try_from(execs).unwrap();
        // A list no bits say, its first second, each later event's second, each event's kind,
        // notice and coalition, and the number of the second's first.
        codes[0] = 16 + count;
        codes.push(0);
        codes.extend(std::iter::repeat_n(0, execs - 1));
        codes.extend([2, 0, 0].repeat(execs));
        codes.push(2);
    });
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(ReadError::Refused)));
}

/// The code of the list of events of a process that only exits, as it happened, and of one found
/// already gone.
const EXIT_LIST: u64 = 4;
const LATE_EXIT_LIST: u64 = 12;

/// A minute of one process that exits, in a list of code `list`, whose evidence says it is
/// `length` bytes long.
fn minute_with_exit(list: u64, length: u8) -> Vec<u8> {
    let open = open_minute_with(1, 1, |_, second| {
        second.processes[0].identity.unique_id = 9;
        second.processes[0].identity.start_awake_ns = 7;
    });
    let bytes = minute_with_codes(&sealed(&open), super::ids::EVENTS, |codes| {
        assert_eq!(codes[..], [0]);
        // The list, its exit's second and that second's first number.
        codes.clear();
        codes.extend([list, 0, 2]);
    });
    let (mut columns, fields) = columns_of(&bytes, super::MINUTE_MAGIC);
    let place = columns
        .iter()
        .position(|column| column.id > super::ids::EXITS)
        .unwrap();
    let exits = crate::test_files::Column {
        id: super::ids::EXITS,
        form: crate::column::FORM_NAMES,
        count: 1,
        // Its process, its second and its evidence.
        bytes: vec![
            0, 0, length, 3, 9, 4, 8, 1, 0, 12, 0, 200, 1, 100, 7, 0, 1, 1,
        ],
    };
    columns.insert(place, exits);

    crate::test_files::columns_written(&(columns, fields), super::MINUTE_MAGIC).unwrap()
}

#[test]
fn an_extended_minute_keeps_lifetime_cpu_separate_from_changes() {
    // Goal: a final measurement cannot become a change on the same tick.
    // Method: decode a literal extended exit beside a row with zero CPU.
    let bytes = minute_with_exit(EXIT_LIST, 15);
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
    let bytes = minute_with_exit(EXIT_LIST, 16);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut file = DecodedFile::new();

    let result = minute.decode_whole(bytes.as_slice(), &mut file);

    assert!(matches!(result, Err(ReadError::Refused)));
}

#[cfg(feature = "capacity")]
mod capacity;

#[test]
fn the_seal_rechecks_the_process_table_against_the_exit() {
    // Goal: a replay with unchanged ticks cannot move the exit to another process.
    // Method: retain the measured exit but supply a table with a different creation.
    let bytes = minute_with_exit(EXIT_LIST, 15);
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
    // Method: change the notice of a measured exit while keeping its evidence.
    let bytes = minute_with_exit(LATE_EXIT_LIST, 15);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_whole(bytes.as_slice(), &mut DecodedFile::new());

    assert!(matches!(result, Err(ReadError::Refused)));
}
