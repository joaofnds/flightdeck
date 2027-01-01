use std::io::{self, Write};
use std::sync::LazyLock;

use model::programs::Program;

use super::{
    Appended, DecodedFile, FileCoalition, FileStarter, OpenFileReader, OpenFileWriter, OpenHeader,
    OpenRead, OpenTables,
};
use crate::allocator_count::allocator_calls_in;
use crate::bounds::{
    PROCESS_ROWS_MAX, PROGRAMS_MAX, RECORD_HEAD_BYTES, RUN_PROGRAMS_MAX, SECOND_COALITIONS_MAX,
    SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX,
};
use crate::second::{
    Absence, Attribution, EventKind, ExitNoticed, Label, MachineValue, NetworkBytes, NetworkRow,
    PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity, ProgramUnavailable, RESIDENT_BYTES, Second,
    SecondCoalition, SecondEvent, SecondProcess, Series, THREADS, Tick, USER_NS, Usage,
};

const MINUTE: u64 = 29_000_000;
const MINUTE_NS: u64 = MINUTE * 60_000_000_000;

impl OpenFileWriter {
    /// Make a reader fixture with the real piece framing and checksums, bypassing
    /// the current writer's per-tick admission checks.
    fn write_fixture_tick(&mut self, second: &Second, sink: &mut impl Write) {
        self.mark();
        self.append_items(second, &programs, sink).unwrap();
    }
}

fn header() -> OpenHeader<'static> {
    OpenHeader {
        run: [7; 16],
        part: 3,
        wall_minute: MINUTE,
        boot: 1_764_000_000,
        retention_offset_ns: -5,
        facts: b"Mac17,8",
    }
}

/// The names of the run's dictionary, made once, so looking one up allocates nothing.
static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..10_000)
        .map(|entry| format!("tool-{entry}-{}", "x".repeat(entry % 200)))
        .collect()
});

/// The run's dictionary: entry `n` is `tool-n`, and entries from 1,000 run from Brave's bundle.
fn programs(entry: u32) -> Program<'static> {
    Program {
        executable_name: NAMES[usize::try_from(entry).unwrap()].as_bytes(),
        app_path: (entry >= 1_000).then_some(b"/Applications/Brave Browser.app".as_slice()),
    }
}

fn identity(unique_id: u64) -> ProcessIdentity {
    ProcessIdentity {
        pid: i32::try_from(unique_id % 90_000).unwrap(),
        unique_id,
        pid_version: 1,
        start_awake_ns: 3_000_000_000 + unique_id,
    }
}

fn process(unique_id: u64, program: u32, cpu: i64, resident: i64) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = cpu;
    values[RESIDENT_BYTES] = resident;
    values[THREADS] = 4;
    SecondProcess {
        identity: identity(unique_id),
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// A coalition that spent 30 ns of CPU time and whose totals count for the App of `program`.
fn coalition(coalition: u64, program: u32) -> SecondCoalition {
    SecondCoalition {
        coalition,
        program,
        usage: Usage::read([1, 0, 30, 0, 0, 0, 0, 0, 0, 20, 49_152, 0, 0]),
    }
}

/// A second at `offset` seconds into the minute with `processes` processes, the first of which
/// spends `offset` ms of CPU, and the rest idle.
fn second_at(second: &mut Second, offset: u64, processes: u64) {
    second.clear();
    second.tick = Tick {
        tick: 100 + offset,
        wall_ns: MINUTE_NS + offset * 1_000_000_000,
        continuous_ns: 5_000 + offset,
        awake_ns: 4_000 + offset,
        elapsed_ns: (offset > 0).then_some(1_000_000_000),
        sources: 0b101,
    };
    let interface = Series {
        reading: 30,
        instance: 2,
    };
    second.label_text.extend_from_slice(b"en0");
    second.labels.push(Label {
        series: interface,
        number: 0,
        text: 0..3,
    });
    second.machine.push(MachineValue {
        series: interface,
        value: i64::try_from(offset).unwrap() * 1_500,
    });
    second.machine.push(MachineValue {
        series: Series {
            reading: 2,
            instance: 0,
        },
        value: f64::to_bits(12.5).cast_signed(),
    });
    for index in 0..processes {
        let cpu = if index == 0 { offset * 1_000_000 } else { 0 };
        let program = u32::try_from(index % 2_000).unwrap();
        second.processes.push(process(
            index + 1,
            program,
            i64::try_from(cpu).unwrap(),
            1 << 20,
        ));
    }
}

fn written(seconds: &[(u64, u64)]) -> Vec<u8> {
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    for &(offset, processes) in seconds {
        second_at(&mut second, offset, processes);
        let appended = writer.append(&second, programs, &mut sink).unwrap();
        assert!(matches!(appended, Appended::Written));
    }
    sink
}

/// A header's fields: run, part, wall minute, boot, retention offset and facts.
type HeaderFields<'facts> = ([u8; 16], u32, u64, u128, i64, &'facts [u8]);

/// The header fields `file` read back.
fn header_read(file: &DecodedFile) -> HeaderFields<'_> {
    (
        file.tables.run,
        file.tables.part,
        file.tables.wall_minute,
        file.tables.boot,
        file.tables.retention_offset_ns,
        &file.tables.facts,
    )
}

/// The header fields `header` wrote.
fn header_written<'facts>(header: &OpenHeader<'facts>) -> HeaderFields<'facts> {
    (
        header.run,
        header.part,
        header.wall_minute,
        header.boot,
        header.retention_offset_ns,
        header.facts,
    )
}

fn read(bytes: &[u8]) -> (DecodedFile, super::Recovered) {
    let mut file = DecodedFile::new();
    let recovered = OpenFileReader::new().read(bytes, &mut file);
    (file, recovered)
}

#[test]
fn a_second_reads_back_as_it_was_written() {
    // Goal: every value of a second survives the open file, gauges included, which the file
    // stores as their change since the process's previous second.
    // Method: write two seconds of three processes, one with readings withheld and one across
    // an exec, plus coalitions and an event, read the file back and compare.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 3);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 3);
    second.processes[1].usage.values[RESIDENT_BYTES] = 3 << 20;
    second.processes[2]
        .usage
        .withhold(USER_NS, Absence::WentBack);
    second.processes[2].attribution = Attribution::WithheldAcrossExec;
    second.coalitions.push(coalition(41, PROGRAM_UNREAD));
    second.events.push(SecondEvent {
        exit: None,
        number: 9,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: identity(77),
        program: 1_005,
    });
    writer.append(&second, programs, &mut sink).unwrap();

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(recovered.whole_length, u64::try_from(sink.len()).unwrap());
    assert_eq!(header_read(&file), header_written(&header()));
    assert_eq!(file.seconds.len(), 2);
    assert_eq!(file.tables.ticks[1], second.tick);
    let rows = &file.process_rows[3..6];
    for (row, written) in rows.iter().zip(&second.processes) {
        assert_eq!(row.usage, written.usage);
        assert_eq!(row.attribution, written.attribution);
    }
    assert_eq!(file.machine[2..4], second.machine[..]);
    assert_eq!(file.coalition_rows[0].usage, second.coalitions[0].usage);
    assert_eq!(
        file.tables.coalitions,
        [FileCoalition {
            id: 41,
            program: None
        }]
    );
    let event = file.events[0];
    let written_event = second.events[0];
    assert_eq!(
        (event.number, event.kind, event.coalition, event.noticed),
        (
            written_event.number,
            written_event.kind.code(),
            written_event.kind.coalition(),
            written_event.kind.noticed_code()
        )
    );
    assert_eq!(
        file.tables.processes[crate::convert::usize_from_u32(event.process)].identity,
        written_event.identity
    );
    assert_eq!(file.tables.processes.len(), 4);
    assert_eq!(file.tables.labels.len(), 1);
}

#[test]
fn a_recovery_read_keeps_the_rows_an_ordinary_read_keeps() {
    // Goal: the mapped rows recovery reads into hold what the heap rows of every other read
    // hold, a torn last second dropped from both.
    // Method: write three seconds with coalitions and an event, tear the last, and compare a
    // recovery read with an ordinary one.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    for offset in 0..3 {
        second_at(&mut second, offset, 3);
        second.coalitions.push(coalition(41, PROGRAM_UNREAD));
        if offset == 1 {
            second.events.push(SecondEvent {
                exit: None,
                number: 9,
                kind: EventKind::Exit(ExitNoticed::OnExit),
                identity: identity(77),
                program: 1_005,
            });
        }
        writer.append(&second, programs, &mut sink).unwrap();
    }
    sink.truncate(sink.len() - 3);
    let mut recovery = DecodedFile::for_recovery().unwrap();

    let recovered = OpenFileReader::new().read(sink.as_slice(), &mut recovery);

    let (ordinary, ordinary_recovered) = read(&sink);
    assert_eq!(recovered, ordinary_recovered);
    assert_eq!(recovery.seconds, ordinary.seconds);
    assert_eq!(recovery.process_rows, ordinary.process_rows);
    assert_eq!(recovery.coalition_rows, ordinary.coalition_rows);
    assert_eq!(recovery.events, ordinary.events);
    assert_eq!(recovery.seconds.len(), 2);
    assert_eq!(recovery.process_rows.len(), 6);
    assert_eq!(recovery.coalition_rows.len(), 2);
    assert_eq!(recovery.events.len(), 1);
    assert_eq!(recovery.process_rows.capacity(), PROCESS_ROWS_MAX);
}

#[test]
fn a_coalition_keeps_the_program_each_second_gave_it() {
    // Goal: a coalition counts for its program's App only in the seconds that name the program,
    // so a second in which one of its processes was read never counts it twice.
    // Method: write a coalition with its program, then without one, then with it again, and
    // read what each second's row names.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    for (offset, program) in [(0, 1_005), (1, PROGRAM_UNREAD), (2, 1_005)] {
        second_at(&mut second, offset, 1);
        second.coalitions.push(coalition(41, program));
        writer.append(&second, programs, &mut sink).unwrap();
    }

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    let named = FileCoalition {
        id: 41,
        program: Some(1),
    };
    let unnamed = FileCoalition {
        id: 41,
        program: None,
    };
    let rows = file.coalition_rows.iter();
    let rows: Vec<_> = rows
        .map(|row| file.tables.coalitions[crate::convert::usize_from_u32(row.coalition)])
        .collect();
    assert_eq!(rows, [named, unnamed, named]);
    let program = &file.tables.programs[1];
    assert_eq!(
        DecodedFile::text(&file.tables.program_text, &program.executable_name),
        programs(1_005).executable_name
    );
}

#[test]
fn a_process_keeps_the_program_that_started_it() {
    // Goal: a file says once which program started a process, and again only where it learns
    // another, since the first program of a coalition can be one macOS starts others through.
    // Method: write a process and one whose starter is not known over four seconds, the starter
    // of the first changing at the third, and read what the file names.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    for (offset, starter) in [(0, 7), (1, 7), (2, 1_005), (3, 1_005)] {
        second_at(&mut second, offset, 2);
        second.starters.extend([starter, PROGRAM_UNREAD]);
        writer.append(&second, programs, &mut sink).unwrap();
    }

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    let named: Vec<_> = (file.tables.starters.iter())
        .map(|&FileStarter { process, program }| {
            let program = &file.tables.programs[crate::convert::usize_from_u32(program)];
            let name = &program.executable_name;
            (process, DecodedFile::text(&file.tables.program_text, name))
        })
        .collect();
    assert_eq!(
        named,
        [
            (0, programs(7).executable_name),
            (0, programs(1_005).executable_name)
        ]
    );
}

/// `second_at` of processes that did nothing, whose rows every version writes alike.
fn idle_second_at(second: &mut Second, offset: u64, processes: u64) {
    second_at(second, offset, processes);
    for process in &mut second.processes {
        process.usage = Usage::read([0; PROCESS_READINGS]);
    }
}

/// A file whose header says it is of `version`, and what goes on writing it.
fn begun_as(version: u8) -> (OpenFileWriter, Vec<u8>) {
    let mut writer = OpenFileWriter::new();
    let mut fields = [0; 256];
    let mut out = crate::varint::Writer::new(&mut fields);
    super::header_encode(&header(), &mut out).unwrap();
    let length = out.length();
    let place = super::OPEN_MAGIC.len();
    assert_eq!(fields[place], 5);
    fields[place] = version;
    let mut sink = Vec::new();
    writer.begin(&header(), &mut Vec::new()).unwrap();
    writer.records.piece[..length].copy_from_slice(&fields[..length]);
    let record = (writer.records).record_fill(super::RECORD_HEADER, super::PIECE_LAST, length);
    sink.extend_from_slice(&writer.records.record[..record.unwrap()]);
    (writer, sink)
}

#[test]
fn a_file_of_the_version_before_starters_reads_and_names_none() {
    // Goal: the open files 0.8.22 left still read, and say of no process what started it.
    // Method: write a second under a header that names that version.
    let (mut writer, mut sink) = begun_as(3);
    let mut second = Second::new();
    idle_second_at(&mut second, 0, 2);
    writer.append(&second, programs, &mut sink).unwrap();

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(file.process_rows.len(), 2);
    assert!(file.tables.starters.is_empty());
}

#[test]
fn a_torn_second_leaves_none_of_the_starters_it_named() {
    // Goal: no starter outlives the program it names, which goes with the torn second.
    // Method: write a second, then one that names a starter, tear the last, and read the file.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 2);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 2);
    second.starters.extend([1_005, PROGRAM_UNREAD]);
    writer.append(&second, programs, &mut sink).unwrap();
    sink.truncate(sink.len() - 3);

    let (file, recovered) = read(&sink);

    assert!(recovered.stopped_early);
    assert_eq!(file.seconds.len(), 1);
    assert_eq!(file.tables.programs.len(), 2);
    assert!(file.tables.starters.is_empty());
}

#[test]
fn a_second_written_again_after_a_failed_write_names_its_starters_again() {
    // Goal: a failed write forgets the starters it named with the rest of its second.
    // Method: fail the write of the second that names a starter, write it again, and compare
    // the file with one whose write never failed.
    let mut second = Second::new();
    let mut written = [0, 1].map(|failures| {
        let mut writer = OpenFileWriter::new();
        let mut disk = FullDisk {
            bytes: Vec::new(),
            room: usize::MAX,
        };
        writer.begin(&header(), &mut disk).unwrap();
        second_at(&mut second, 0, 2);
        second.starters.extend([7, 7]);
        writer.append(&second, programs, &mut disk).unwrap();
        second_at(&mut second, 1, 2);
        second.starters.extend([1_005, 7]);
        for _failure in 0..failures {
            disk.room = disk.bytes.len();
            writer.append(&second, programs, &mut disk).unwrap_err();
            disk.room = usize::MAX;
        }
        writer.append(&second, programs, &mut disk).unwrap();
        disk.bytes
    });

    let [never, once] = &mut written;
    assert_eq!(once, never);
}

/// What a reader takes of a file of `version` whose second second says that the program of index
/// `program` started the process of index `process`, where the file holds two of each. The item has
/// a checksum of its own, so nothing but its content refuses it.
fn starter_read(version: u8, (process, program): (u8, u8)) -> (DecodedFile, super::Recovered) {
    let (mut writer, mut sink) = begun_as(version);
    let mut second = Second::new();
    idle_second_at(&mut second, 0, 2);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 0);
    writer.records.piece_number = 0;
    writer
        .records
        .item(&mut sink, |out| {
            super::tick_encode(&second, out)?;
            out.bytes(&[super::ITEM_STARTER, process, program])
        })
        .unwrap();
    writer
        .records
        .flush_piece(super::PIECE_LAST, &mut sink)
        .unwrap();
    read(&sink)
}

#[test]
fn a_starter_the_file_names_is_read() {
    // Goal: the refusals below are of what they name. Method: name the last process and program in
    // a file of each version that holds starters.
    for version in [4, 5] {
        let (file, recovered) = starter_read(version, (1, 1));

        assert!(!recovered.stopped_early);
        assert_eq!(file.seconds.len(), 2);
        assert_eq!(file.tables.starters.len(), 1);
    }
}

#[test]
fn a_starter_of_a_process_past_the_table_invalidates_the_whole_tick() {
    // Goal: no index of a damaged file reaches past its process table.
    // Method: name the process one past the last.
    let (file, recovered) = starter_read(5, (2, 0));

    assert!(recovered.stopped_early);
    assert_eq!(file.seconds.len(), 1);
}

#[test]
fn a_starter_past_the_program_table_invalidates_the_whole_tick() {
    // Goal: no index of a damaged file reaches past its program table.
    // Method: name the program one past the last.
    let (file, recovered) = starter_read(5, (0, 2));

    assert!(recovered.stopped_early);
    assert_eq!(file.seconds.len(), 1);
}

#[test]
fn a_starter_in_a_file_of_a_version_without_them_invalidates_the_whole_tick() {
    // Goal: only bytes nobody wrote put a starter in an older file, so nothing takes them for one.
    // Method: read the good item above in a file of the version before starters.
    let (file, recovered) = starter_read(3, (1, 1));

    assert!(recovered.stopped_early);
    assert_eq!(file.seconds.len(), 1);
}

#[test]
fn a_file_whose_program_table_is_nearly_full_asks_for_a_new_part_before_a_coalition_s_program() {
    // Goal: a coalition's program takes a place in the file's program table as a process's does,
    // so a second whose coalitions name more programs than the table has left goes to a new part
    // rather than leaving a program out.
    // Method: fill the table but for one place, then append a second whose two coalitions name
    // two new programs.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let named = u32::try_from(PROGRAMS_MAX).unwrap() - 1;
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 0);
    let one_name = |_entry: u32| programs(0);
    for program in 0..named {
        second
            .processes
            .push(process(u64::from(program) + 1, program, 0, 0));
    }
    writer.append(&second, one_name, &mut sink).unwrap();
    second_at(&mut second, 1, 0);
    second.coalitions.push(coalition(41, named));
    second.coalitions.push(coalition(42, named + 1));

    let appended = writer.append(&second, one_name, &mut sink).unwrap();

    assert!(matches!(appended, Appended::NewPartNeeded));
}

#[test]
fn a_file_written_before_coalitions_named_a_program_reads_as_it_did() {
    // Goal: a recording keeps the open files of earlier builds, so the item those builds wrote
    // for a coalition still reads, as a coalition of no program.
    // Method: read a literal pair of that item and its row, framed by the production encoder.
    let mut sink = Vec::new();
    let mut writer = OpenFileWriter::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut second = Second::new();
    second_at(&mut second, 0, 0);
    writer
        .records
        .item(&mut sink, |out| {
            super::tick_encode(&second, out)?;
            out.bytes(&[4, 41, 8, 0, 8])
        })
        .unwrap();
    writer
        .records
        .flush_piece(super::PIECE_LAST, &mut sink)
        .unwrap();

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(
        file.tables.coalitions,
        [FileCoalition {
            id: 41,
            program: None
        }]
    );
    assert_eq!(file.coalition_rows.len(), 1);
}

#[test]
fn a_coalition_of_a_program_the_file_does_not_hold_invalidates_the_whole_tick() {
    // Goal: a coalition names only a program the file already named, so a reader never indexes
    // past the file's program table.
    // Method: read a literal item that names program 0 in a file of no program.
    let mut sink = Vec::new();
    let mut writer = OpenFileWriter::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut second = Second::new();
    second_at(&mut second, 0, 0);
    writer
        .records
        .item(&mut sink, |out| {
            super::tick_encode(&second, out)?;
            out.bytes(&[12, 41, 0])
        })
        .unwrap();
    writer
        .records
        .flush_piece(super::PIECE_LAST, &mut sink)
        .unwrap();

    let (file, recovered) = read(&sink);

    assert!(recovered.stopped_early);
    assert!(file.seconds.is_empty());
}

#[test]
fn a_second_larger_than_a_piece_spans_pieces_and_reads_back() {
    // Goal: a second of thousands of processes with long names, past one piece's 256 KiB, is cut
    // into pieces that read back whole.
    // Method: write a second of 9,000 processes of distinct programs and compare the rows read.
    let mut second = Second::new();
    second_at(&mut second, 0, 0);
    for unique_id in 0..9_000 {
        let program = u32::try_from(unique_id).unwrap();
        let cpu = i64::try_from(unique_id).unwrap() * 977;
        second
            .processes
            .push(process(unique_id, program, cpu, 1 << 30));
    }
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();

    writer.append(&second, programs, &mut sink).unwrap();
    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(file.process_rows.len(), 9_000);
    assert_eq!(
        file.process_rows[8_999].usage,
        second.processes[8_999].usage
    );
    assert_eq!(file.tables.programs.len(), 9_000);
    assert!(file.tables.program_text.len() > crate::bounds::PIECE_RAW_BYTES_MAX);
}

fn event_batch(count: u64) -> Second {
    let mut second = Second::new();
    second_at(&mut second, 1, 1);
    second.events.extend((1..=count).map(|number| SecondEvent {
        number,
        kind: EventKind::Exec,
        identity: identity(1),
        program: 0,
        exit: None,
    }));
    second
}

#[test]
#[should_panic(expected = "second.events.len() <= SECOND_EVENTS_MAX")]
fn the_writer_stops_at_the_first_event_over_the_tick_limit() {
    // Check the writer’s admission bound with one event too many.
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header(), &mut bytes).unwrap();
    writer
        .append(&event_batch(20_737), programs, &mut bytes)
        .unwrap();
}

#[test]
fn an_open_tick_past_the_reader_event_limit_leaves_only_the_whole_prefix() {
    // Keep the preceding tick intact when one extra event invalidates the next tick.
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header(), &mut bytes).unwrap();
    let mut first = Second::new();
    second_at(&mut first, 0, 1);
    writer.append(&first, programs, &mut bytes).unwrap();
    let prefix = writer.whole_length();
    writer.write_fixture_tick(&event_batch(20_737), &mut bytes);

    let (file, recovered) = read(&bytes);

    assert!(recovered.stopped_early);
    assert_eq!(recovered.whole_length, prefix);
    assert_eq!(file.tables.ticks, [first.tick]);
    assert!(file.events.is_empty());
}

#[test]
#[should_panic(expected = "second.processes.len() <= SECOND_PROCESSES_MAX")]
fn a_second_of_more_processes_than_a_tick_reads_stops_the_writer() {
    // Goal: a second past the most processes a tick reads stops the writer at its first check,
    // rather than past the file's process table, which the file's first second always passes.
    // Method: append a second of one process more than a tick reads to a new file.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    let processes = u64::try_from(SECOND_PROCESSES_MAX + 1).unwrap();
    second_at(&mut second, 0, processes);

    writer.append(&second, programs, &mut sink).unwrap();
}

#[test]
fn appending_a_second_allocates_nothing() {
    // Goal: the collector appends a second every tick, so an append may not allocate
    // (coding-style.md, Memory).
    // Method: make the writer, the sink's room and the second first, then count the allocator's
    // calls over sixty appends of a thousand processes, new programs among them.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::with_capacity(64 << 20);
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    programs(0);

    let calls = allocator_calls_in(|| {
        for offset in 0..60 {
            second_at(&mut second, offset, 1_000);
            second.tick.elapsed_ns = Some(1_000_000_000);
            second.network.push(NetworkRow::default());
            writer.append(&second, programs, &mut sink).unwrap();
        }
    });

    assert_eq!(calls, 0);
}

#[test]
fn a_first_second_that_names_a_whole_dictionary_allocates_nothing() {
    // Goal: a file takes its first second whatever it holds, so the list of the programs it
    // names has room for as many as its processes, what started them, events and coalitions can.
    // Method: append a second at all three row limits, each row and each starter a program of its
    // own until the run's dictionary is spent, and count the allocator's calls.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::with_capacity(64 << 20);
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut entries = (0_u32..).map(|entry| entry % u32::try_from(RUN_PROGRAMS_MAX).unwrap());
    for unique_id in (1_u64..).take(SECOND_PROCESSES_MAX) {
        let program = entries.next().unwrap();
        second.processes.push(process(unique_id, program, 0, 0));
        second.starters.push(entries.next().unwrap());
    }
    for number in (1_u64..).take(SECOND_EVENTS_MAX) {
        second.events.push(SecondEvent {
            number,
            kind: EventKind::Exec,
            identity: identity(number),
            program: entries.next().unwrap(),
            exit: None,
        });
    }
    for id in (1_u64..).take(SECOND_COALITIONS_MAX) {
        second
            .coalitions
            .push(coalition(id, entries.next().unwrap()));
    }
    let tool = |_entry| Program {
        executable_name: b"tool",
        app_path: None,
    };

    let calls = allocator_calls_in(|| {
        writer.append(&second, tool, &mut sink).unwrap();
    });

    assert_eq!(calls, 0);
}

#[test]
fn reading_a_minute_back_for_its_seal_allocates_nothing() {
    // Goal: the collector's seal reads each open file back before it writes the minute file,
    // so the read may not allocate (coding-style.md, Memory).
    // Method: write sixty seconds of a thousand processes, make the reader and the decoded
    // file first, then count the allocator's calls over two reads of the whole file.
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::with_capacity(64 << 20);
    let mut second = Second::new();
    writer.begin(&header(), &mut bytes).unwrap();
    for offset in 0..60 {
        second_at(&mut second, offset, 1_000);
        second.tick.elapsed_ns = Some(1_000_000_000);
        second.network.push(NetworkRow::default());
        writer.append(&second, programs, &mut bytes).unwrap();
    }
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::new();

    let calls = allocator_calls_in(|| {
        for _read in 0..2 {
            reader.read(bytes.as_slice(), &mut file);
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(file.seconds.len(), 60);
    assert_eq!(file.process_rows.len(), 60_000);
    assert_eq!(file.network.len(), 60);
}

mod when_the_file_is_damaged {
    use super::*;

    #[test]
    fn a_file_cut_inside_a_second_keeps_the_seconds_before_it() {
        // Goal: a crash mid-write leaves every second before the torn one whole (Recovery).
        // Method: write three seconds, cut the file one byte short, and read it.
        let bytes = written(&[(0, 50), (1, 50), (2, 50)]);
        let two = written(&[(0, 50), (1, 50)]).len();

        let (file, recovered) = read(&bytes[..bytes.len() - 1]);

        assert_eq!(file.seconds.len(), 2);
        assert_eq!(recovered.whole_length, u64::try_from(two).unwrap());
        assert!(recovered.stopped_early);
        assert_eq!(file.process_rows.len(), 100);
    }

    #[test]
    fn a_flipped_bit_stops_the_read_at_its_record() {
        // Goal: a record whose bytes changed is refused by its CRC, and nothing after it is
        // read, since a later second's gauges are changes from the lost one.
        // Method: flip one bit inside the second second's record and read.
        let one = written(&[(0, 50)]).len();
        let mut bytes = written(&[(0, 50), (1, 50), (2, 50)]);
        bytes[one + 20] ^= 0x10;

        let (file, recovered) = read(&bytes);

        assert_eq!(file.seconds.len(), 1);
        assert_eq!(recovered.whole_length, u64::try_from(one).unwrap());
    }

    #[test]
    fn a_second_cut_in_its_last_piece_leaves_nothing_of_its_earlier_pieces() {
        // Goal: a torn second is dropped whole, even where its first pieces were whole, so no
        // process of it reads as if the second had held only those.
        // Method: write a small second, then one of 9,000 processes that takes several pieces,
        // cut the file one byte short, and read it.
        let mut second = Second::new();
        let mut writer = OpenFileWriter::new();
        let mut sink = Vec::new();
        writer.begin(&header(), &mut sink).unwrap();
        second_at(&mut second, 0, 10);
        writer.append(&second, programs, &mut sink).unwrap();
        let one = sink.len();
        second_at(&mut second, 1, 9_000);
        writer.append(&second, programs, &mut sink).unwrap();

        let (file, recovered) = read(&sink[..sink.len() - 1]);

        assert_eq!(file.seconds.len(), 1);
        assert_eq!(file.process_rows.len(), 10);
        assert_eq!(file.tables.processes.len(), 10);
        assert_eq!(file.tables.programs.len(), 10);
        assert_eq!(recovered.whole_length, u64::try_from(one).unwrap());
    }

    #[test]
    fn a_record_whose_crc_differs_is_refused() {
        // Goal: a record is used only where its CRC32C matches its bytes, whatever else in it
        // would still decode.
        // Method: flip a bit of the second second's stored CRC, leaving its bytes as written.
        let one = written(&[(0, 5)]).len();
        let mut bytes = written(&[(0, 5), (1, 5)]);
        bytes[one + 4] ^= 1;

        let (file, _recovered) = read(&bytes);

        assert_eq!(file.seconds.len(), 1);
    }

    #[test]
    fn a_file_without_its_header_holds_nothing() {
        // Goal: a file whose header record is damaged gives no second, since nothing says whose
        // seconds they are.
        // Method: flip a bit of the header record and read.
        let mut bytes = written(&[(0, 5)]);
        bytes[10] ^= 1;

        let (file, recovered) = read(&bytes);

        assert!(!recovered.header);
        assert!(file.seconds.is_empty());
    }
}

/// A sink that takes `room` bytes and then fails every write, as a full disk does.
struct FullDisk {
    bytes: Vec<u8>,
    room: usize,
}

impl Write for FullDisk {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let count = buffer.len().min(self.room - self.bytes.len());
        if count == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.bytes.extend_from_slice(&buffer[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failed_write_leaves_the_writer_as_before_the_second() {
    // Goal: after a write fails and the file is cut back to its whole seconds, the next second
    // appends as if the failed one never happened, so its new processes and its gauges read back
    // right (When a write fails).
    // Method: fail the second second part-way, cut the bytes back to `whole_length`, append a
    // third second with a new process and moved gauges, and read the file.
    let mut writer = OpenFileWriter::new();
    let mut second = Second::new();
    let mut disk = FullDisk {
        bytes: Vec::new(),
        room: usize::MAX,
    };
    writer.begin(&header(), &mut disk).unwrap();
    second_at(&mut second, 0, 20);
    writer.append(&second, programs, &mut disk).unwrap();
    disk.room = disk.bytes.len() + 30;
    second_at(&mut second, 1, 40);
    second.processes[0].usage.values[RESIDENT_BYTES] = 9 << 20;

    let failed = writer.append(&second, programs, &mut disk);
    disk.bytes
        .truncate(usize::try_from(writer.whole_length()).unwrap());
    disk.room = usize::MAX;
    second_at(&mut second, 2, 30);
    second.processes[0].usage.values[RESIDENT_BYTES] = 5 << 20;
    writer.append(&second, programs, &mut disk).unwrap();
    let (file, recovered) = read(&disk.bytes);

    assert!(failed.is_err());
    assert!(!recovered.stopped_early);
    assert_eq!(file.seconds.len(), 2);
    assert_eq!(file.tables.processes.len(), 30);
    assert_eq!(file.process_rows[20].usage, second.processes[0].usage);
    assert_eq!(file.process_rows[49].usage, second.processes[29].usage);
}

#[test]
fn a_file_past_its_seconds_asks_for_a_new_part() {
    // Goal: the writer never passes a file's bound of 120 seconds, and writes nothing of the
    // second that would.
    // Method: append 121 seconds that tick 400 ms apart, inside one wall minute.
    let mut writer = OpenFileWriter::new();
    let mut second = Second::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut appended = Vec::new();
    for half in 0..121 {
        second_at(&mut second, 0, 2);
        second.tick.tick = half;
        second.tick.wall_ns = MINUTE_NS + half * 400_000_000;
        appended.push(writer.append(&second, programs, &mut sink).unwrap());
    }

    let length = sink.len();
    let last = appended.pop();

    assert!(matches!(last, Some(Appended::NewPartNeeded)));
    assert!(
        appended
            .iter()
            .all(|done| matches!(done, Appended::Written))
    );
    assert_eq!(writer.whole_length(), u64::try_from(length).unwrap());
    assert_eq!(read(&sink).0.seconds.len(), 120);
}

#[test]
fn a_file_the_disk_cannot_read_is_reported_unreadable_rather_than_torn() {
    // Goal: recovery tells a read the disk failed from a torn tail, so a seal tries the minute
    // again rather than cut it at the failed read (review ST6).
    // Method: read a file of three seconds whose reads fail past its first second.
    let bytes = written(&[(0, 2), (1, 2), (2, 2)]);
    let (_, whole) = read(&bytes[..bytes.len() / 2]);
    let source = crate::test_files::FailingSource {
        bytes: &bytes,
        fails_from: whole.whole_length + 1,
    };
    let mut file = DecodedFile::new();

    let recovered = OpenFileReader::new().read(&source, &mut file);

    assert_eq!(recovered.unreadable, Some(io::ErrorKind::Other));
}

#[test]
fn reading_a_file_s_header_reads_none_of_its_seconds() {
    // Goal: the newest reading of a recording lies in the newest minute an open file's header
    // names, so finding it reads each open file's header alone rather than each of its seconds
    // (TASK-224.8 security review finding 5).
    // Method: read the header of a file of three seconds whose reads fail past its header.
    let bytes = written(&[(0, 2), (1, 2), (2, 2)]);
    let source = crate::test_files::FailingSource {
        bytes: &bytes,
        fails_from: u64::try_from(written(&[]).len()).unwrap(),
    };
    let mut tables = OpenTables::new();

    let read = OpenFileReader::new().read_header(&source, &mut tables);

    assert_eq!((read, tables.wall_minute), (Ok(true), MINUTE));
}

#[test]
fn keeps_a_program_first_read_on_the_second_tick() {
    // Read back two ticks of one creation to check that a later lookup names only its own tick.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 0);
    second.processes.push(process(42, PROGRAM_UNREAD, 0, 4_096));
    second.processes[0].attribution = Attribution::ProgramUnread(ProgramUnavailable::Refused);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 0);
    second.processes.push(process(42, 3, 10, 8_192));

    writer.append(&second, programs, &mut sink).unwrap();
    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    let [first, next] = [0, 1].map(|index| {
        file.tables.processes[crate::convert::usize_from_u32(file.process_rows[index].process)]
    });
    assert_eq!(first.identity, identity(42));
    assert_eq!(first.program, None);
    assert_eq!(next.identity, identity(42));
    assert_eq!(next.program, Some(0));
    assert_eq!(file.tables.program_text, programs(3).executable_name);
    assert_eq!(file.process_rows[1].usage, second.processes[0].usage);
}

#[test]
fn shares_an_entry_only_for_matching_creation_and_program_evidence() {
    // Vary every combination of the five fields over 32 ticks. Each event must
    // share its row's entry and each new combination must get its own.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut expected = Vec::new();

    for offset in 0..32_u8 {
        second_at(&mut second, u64::from(offset), 0);
        let mut row = process(42, u32::from(offset & 1), 0, 4_096);
        row.identity.pid += i32::from((offset >> 1) & 1);
        row.identity.unique_id += u64::from((offset >> 2) & 1);
        row.identity.pid_version += i32::from((offset >> 3) & 1);
        row.identity.start_awake_ns += u64::from((offset >> 4) & 1);
        second.processes.push(row);
        second.events.push(SecondEvent {
            exit: None,
            number: u64::from(offset) + 1,
            kind: EventKind::Exec,
            identity: row.identity,
            program: row.program,
        });
        expected.push(super::FileProcess {
            identity: row.identity,
            program: Some(row.program),
        });
        writer.append(&second, programs, &mut sink).unwrap();
    }
    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(file.tables.processes, expected);
    for number in 0..32_u32 {
        let index = crate::convert::usize_from_u32(number);
        assert_eq!(file.process_rows[index].process, number);
        assert_eq!(file.events[index].process, number);
    }
}

#[test]
fn keeps_unverified_observations_of_one_pid_separate() {
    // Write two ticks and an exit under one pid without creation evidence. Even the
    // exit and the row in its tick could belong to different processes.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut unknown = process(42, PROGRAM_UNREAD, 0, 4_096);
    unknown.identity = ProcessIdentity {
        pid: 42,
        unique_id: 0,
        pid_version: 0,
        start_awake_ns: 0,
    };
    unknown.attribution = Attribution::ProgramUnread(ProgramUnavailable::Gone);
    second_at(&mut second, 0, 0);
    second.processes.push(unknown);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 0);
    second.processes.push(unknown);
    second.events.push(SecondEvent {
        exit: None,
        number: 1,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: unknown.identity,
        program: PROGRAM_UNREAD,
    });

    writer.append(&second, programs, &mut sink).unwrap();
    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(file.tables.processes.len(), 3);
    assert_eq!(file.process_rows[0].process, 0);
    assert_eq!(file.process_rows[1].process, 1);
    assert_eq!(file.events[0].process, 2);
    assert_eq!(writer.processes.count(), 0);
}

#[test]
fn processes_whose_creation_was_not_read_keep_an_entry_each() {
    // Goal: two processes whose creation the collector could not read, so whose unique id is
    // zero, stay two processes in the file rather than share one entry.
    // Method: write one second of two such processes under different pids and read the file's
    // process table back.
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    let mut second = Second::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 0);
    for pid in [41, 42] {
        let mut row = process(0, 3, 0, 4_096);
        row.identity = ProcessIdentity {
            pid,
            unique_id: 0,
            pid_version: 0,
            start_awake_ns: 0,
        };
        second.processes.push(row);
    }

    writer.append(&second, programs, &mut sink).unwrap();

    let (file, _) = read(&sink);
    let pids: Vec<i32> = file
        .tables
        .processes
        .iter()
        .map(|process| process.identity.pid)
        .collect();
    assert_eq!(pids, [41, 42]);
}

#[test]
fn a_replay_hands_out_what_a_read_keeps() {
    // Goal: a seal takes an open file in passes, each a replay of the bytes a first read found
    // whole, so a replay gives each item a read gives, gauges as read included.
    // Method: write three seconds, read the file, replay its whole bytes into a second decoded
    // file, and compare the two.
    let bytes = written(&[(0, 30), (1, 30), (2, 31)]);
    let (file, recovered) = read(&bytes);
    let mut replayed = DecodedFile::new();

    OpenFileReader::new()
        .replay(bytes.as_slice(), recovered.whole_length, &mut replayed)
        .unwrap();

    assert_eq!(replayed.seconds, file.seconds);
    assert_eq!(replayed.tables.processes, file.tables.processes);
    assert_eq!(replayed.process_rows, file.process_rows);
    assert_eq!(replayed.events, file.events);
    assert_eq!(header_read(&replayed), header_read(&file));
}

/// The bytes of a file of two seconds, `change`d after a first read found them whole, which a
/// file that changed between two passes of a seal gives.
fn replayed_after(change: fn(&mut Vec<u8>)) -> io::Result<()> {
    let mut bytes = written(&[(0, 30), (1, 30)]);
    let (_, recovered) = read(&bytes);
    change(&mut bytes);
    OpenFileReader::new().replay(
        bytes.as_slice(),
        recovered.whole_length,
        &mut DecodedFile::new(),
    )
}

macro_rules! replay_no_longer_whole_cases {
    ($($name:ident: $change:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a replay reads bytes an earlier read found whole, so bytes that now end
                // early or no longer check, as a file changed between two passes gives, fail
                // the pass rather than hand out a part of the minute.
                // Method: replay the whole length of a file changed after the first read.
                let replayed = replayed_after($change);

                assert_eq!(replayed.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        )*
    };
}

replay_no_longer_whole_cases! {
    a_replay_of_a_file_cut_inside_a_record_fails: |bytes| bytes.truncate(bytes.len() - 3);
    a_replay_of_a_file_cut_where_a_second_ends_fails:
        |bytes| bytes.truncate(written(&[(0, 30)]).len());
    a_replay_of_a_file_whose_last_byte_changed_fails: |bytes| {
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
    };
}

/// The file `bytes` holds, read whole from its start, for comparing with a read that went on.
fn whole_read(bytes: &[u8]) -> OpenRead {
    let mut open = OpenRead::new();
    OpenFileReader::new().read_on(bytes, &mut open);
    open
}

/// Asserts that `left` and `right` hold the same header, tables, seconds and rows, each in an
/// assertion of its own, so a failure names what differs.
fn assert_same_file(left: &DecodedFile, right: &DecodedFile) {
    assert_eq!(header_read(left), header_read(right));
    assert_eq!(left.tables.programs, right.tables.programs);
    assert_eq!(left.tables.program_text, right.tables.program_text);
    assert_eq!(left.tables.processes, right.tables.processes);
    assert_eq!(left.tables.coalitions, right.tables.coalitions);
    assert_eq!(left.tables.labels, right.tables.labels);
    assert_eq!(left.tables.label_text, right.tables.label_text);
    assert_eq!(left.tables.ticks, right.tables.ticks);
    assert_eq!(left.seconds, right.seconds);
    assert_eq!(left.machine, right.machine);
    assert_eq!(left.process_rows, right.process_rows);
    assert_eq!(left.network, right.network);
    assert_eq!(left.coalition_rows, right.coalition_rows);
    assert_eq!(left.events, right.events);
}

#[test]
fn a_read_that_goes_on_gives_what_a_read_of_the_whole_file_gives() {
    // Goal: a reader of the open minute goes on from where its last read stopped as the collector
    // appends seconds, and ends with what a read of the whole file from its start gives, gauges
    // added up across the two reads included.
    // Method: read a file of two seconds, append a third, read on, and compare with a read of the
    // three seconds from the start.
    let bytes = written(&[(0, 30), (1, 30), (2, 31)]);
    let two_seconds = written(&[(0, 30), (1, 30)]);
    let mut reader = OpenFileReader::new();
    let mut open = OpenRead::new();
    reader.read_on(two_seconds.as_slice(), &mut open);

    let recovered = reader.read_on(bytes.as_slice(), &mut open);

    assert_eq!(recovered.whole_length, u64::try_from(bytes.len()).unwrap());
    assert_same_file(open.file(), whole_read(&bytes).file());
}

#[test]
fn a_read_that_goes_on_reads_none_of_the_seconds_it_read() {
    // Goal: a read of the open minute costs the seconds appended since the last read, not the
    // whole minute again.
    // Method: read a file of two seconds, append a third, read on, and count the bytes it read
    // between the header and the end of the second second.
    let bytes = written(&[(0, 30), (1, 30), (2, 31)]);
    let two_seconds = written(&[(0, 30), (1, 30)]);
    let mut reader = OpenFileReader::new();
    let mut open = OpenRead::new();
    reader.read_on(two_seconds.as_slice(), &mut open);
    let source = crate::test_files::CountingSource {
        bytes: &bytes,
        counted: vec![(1, u64::try_from(two_seconds.len()).unwrap())],
        read: std::cell::Cell::new(0),
    };

    reader.read_on(&source, &mut open);

    assert_eq!(source.read.get(), 0);
}

/// The series of the whole-Mac values of each second of `file`, in the order it holds them.
fn machine_series(file: &DecodedFile) -> Vec<Vec<Series>> {
    file.seconds
        .iter()
        .map(|second| {
            let start = crate::convert::usize_from_u32(second.machine.start);
            let values = &file.machine[start..crate::convert::usize_from_u32(second.machine.end)];
            values.iter().map(|value| value.series).collect()
        })
        .collect()
}

mod when_a_read_stopped_short {
    use super::*;

    #[test]
    fn a_read_that_goes_on_after_a_failed_read_gives_each_second_s_values_in_series_order() {
        // Goal: a line finds a second's whole-Mac values by searching them in series order, which a
        // file holds in the order the collector filled them, so every second a read keeps is in
        // that order, the seconds a read took in before the disk failed it included, which the next
        // read goes on past.
        // Method: read on over a file of one second, then over three seconds the disk fails to read
        // past the second, then over the whole file, and list each second's series.
        let bytes = written(&[(0, 30), (1, 30), (2, 31)]);
        let mut reader = OpenFileReader::new();
        let mut open = OpenRead::new();
        reader.read_on(&bytes[..written(&[(0, 30)]).len()], &mut open);
        let failing = crate::test_files::FailingSource {
            bytes: &bytes,
            fails_from: u64::try_from(written(&[(0, 30), (1, 30)]).len()).unwrap() + 1,
        };
        let failed = reader.read_on(&failing, &mut open);
        assert!(failed.unreadable.is_some());

        reader.read_on(bytes.as_slice(), &mut open);

        let in_order = vec![
            Series {
                reading: 2,
                instance: 0,
            },
            Series {
                reading: 30,
                instance: 2,
            },
        ];
        assert_eq!(machine_series(open.file()), vec![in_order; 3]);
    }

    #[test]
    fn a_read_that_stopped_inside_a_second_goes_on_from_the_file_s_start() {
        // Goal: a reader that caught the collector between two pieces of a second took in that
        // second's first piece, which changed what it counted, so its next read still ends with
        // what a read of the whole file gives.
        // Method: write a second of 4,000 processes, then a second that adds 6,000 processes of
        // long names, which spans pieces, read the file cut after that second's first piece, read
        // on over the whole file, and compare with a read of the whole file.
        let mut writer = OpenFileWriter::new();
        let mut bytes = Vec::new();
        let mut second = Second::new();
        writer.begin(&header(), &mut bytes).unwrap();
        let mut second_ends = Vec::new();
        for (offset, processes) in [(0, 4_000), (1, 10_000)] {
            second_at(&mut second, offset, 0);
            for unique_id in 0..processes {
                let program = u32::try_from(unique_id).unwrap();
                let resident = i64::try_from(offset + 1).unwrap() << 20;
                second
                    .processes
                    .push(process(unique_id, program, 0, resident));
            }
            writer.append(&second, programs, &mut bytes).unwrap();
            second_ends.push(bytes.len());
        }
        let first_second = second_ends[0];
        let mut reader = OpenFileReader::new();
        let mut open = OpenRead::new();
        reader.read_on(&bytes[..first_second], &mut open);
        let piece = &bytes[first_second..first_second + 4];
        let piece_end = first_second
            + RECORD_HEAD_BYTES
            + usize::try_from(u32::from_le_bytes(piece.try_into().unwrap())).unwrap();
        assert!(piece_end < bytes.len(), "the second second spans pieces");
        reader.read_on(&bytes[..piece_end], &mut open);

        reader.read_on(bytes.as_slice(), &mut open);

        assert_same_file(open.file(), whole_read(&bytes).file());
    }
}

/// An exit without evidence and a second exit with an independent, literal payload. Only the
/// record framing and tick use the production encoder, so the CRC covers each edit.
fn exit_fixture(length: u8, unique_id: u8) -> Vec<u8> {
    let mut sink = Vec::new();
    let mut writer = OpenFileWriter::new();
    writer.begin(&header(), &mut sink).unwrap();
    let mut second = Second::new();
    second_at(&mut second, 0, 0);
    writer
        .records
        .item(&mut sink, |out| {
            super::tick_encode(&second, out)?;
            out.bytes(&[2, 1, b'p', 0, 3, 18, unique_id, 4, 7, 1])?;
            out.bytes(&[9, 1, 3, 0, 0, 1, 10, 2, 3, 0, 0, 1])?;
            out.bytes(&[length, 3, 9, 4, 8, 1, 0, 12, 0, 200, 1, 100, 7, 0, 1, 1])
        })
        .unwrap();
    writer
        .records
        .flush_piece(super::PIECE_LAST, &mut sink)
        .unwrap();
    sink
}

#[test]
fn exits_with_and_without_evidence_share_a_tick() {
    // Goal: a reader recognizes both layouts without inferring CPU for the old exit.
    // Method: read a literal pair under a single record checksum.
    let bytes = exit_fixture(15, 9);

    let (file, recovered) = read(&bytes);

    assert!(!recovered.stopped_early);
    assert_eq!(file.events.len(), 2);
    assert_eq!(file.events[0].exit, None);
    assert_eq!(
        file.events[1].exit.unwrap().cpu,
        crate::exit::ExitCPU::Verified(crate::exit::FinalCPU {
            user_ns: Some(200),
            system_ns: Some(100),
            start_awake_ns: Some(7),
        })
    );
}

#[test]
fn a_short_exit_payload_invalidates_the_whole_tick() {
    // Goal: reject a field crossing its declared boundary despite a good CRC.
    // Method: shorten the payload by one byte and look for the preceding event.
    let (file, recovered) = read(&exit_fixture(14, 9));

    assert!(recovered.stopped_early);
    assert!(file.events.is_empty());
    assert!(file.seconds.is_empty());
}

#[test]
fn an_exit_for_a_different_process_invalidates_the_whole_tick() {
    // Goal: a replacement process cannot receive verified lifetime CPU.
    // Method: name another creation in the process table with a valid checksum.
    let (file, recovered) = read(&exit_fixture(15, 8));

    assert!(recovered.stopped_early);
    assert!(file.events.is_empty());
}

#[test]
fn the_chart_cache_checks_exits_without_reserving_an_event_table() {
    // Goal: adding exit evidence does not grow the live chart cache.
    // Method: compare a whole tick with one naming the wrong process through read_on.
    let valid = whole_read(&exit_fixture(15, 9));
    let refused = whole_read(&exit_fixture(15, 8));

    assert_eq!(valid.file().seconds.len(), 1);
    assert_eq!(valid.file().events.capacity(), 0);
    assert!(refused.file().seconds.is_empty());
}

#[test]
fn an_append_refuses_a_mismatched_exit_before_committing_the_tick() {
    // Goal: a relabelled exit cannot make the reader lose the rest of the minute.
    // Method: assign a valid payload to another process and retry with the right one.
    let (source, _) = read(&exit_fixture(15, 9));
    let mut second = Second::new();
    second_at(&mut second, 0, 0);
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header(), &mut bytes).unwrap();
    second.events.push(SecondEvent {
        exit: source.events[1].exit,
        number: 2,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: identity(10),
        program: 0,
    });

    let error = writer.append(&second, programs, &mut bytes).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(writer.seconds(), 0);
    second.events[0].identity = source.tables.processes[0].identity;
    writer.append(&second, programs, &mut bytes).unwrap();
    assert_eq!(read(&bytes).0.events, source.events[1..]);
}

#[test]
fn retry_keeps_file_numbers_and_gauges_across_unverified_rows() {
    // Compare the file with a clean write when the middle append interleaves an
    // unverified row with both a new process and one whose gauges have changed.
    let write = |fail: bool| {
        let mut writer = OpenFileWriter::new();
        let mut disk = FullDisk {
            bytes: Vec::new(),
            room: usize::MAX,
        };
        let mut second = Second::new();
        writer.begin(&header(), &mut disk).unwrap();
        for tick in 0..3 {
            second_at(&mut second, tick, 3 + tick);
            second.processes[0].identity.unique_id = 0;
            second.processes[1].usage.values[RESIDENT_BYTES] = 100 + i64::try_from(tick).unwrap();
            if fail && tick == 1 {
                disk.room = disk.bytes.len() + 1;
                assert!(writer.append(&second, programs, &mut disk).is_err());
                disk.bytes
                    .truncate(usize::try_from(writer.whole_length()).unwrap());
                disk.room = usize::MAX;
            }
            writer.append(&second, programs, &mut disk).unwrap();
        }
        disk.bytes
    };
    let bytes = write(true);
    assert_eq!(bytes, write(false));
    let (file, recovered) = read(&bytes);
    assert!(!recovered.stopped_early);
    assert_eq!(file.tables.processes.len(), 7);
    assert_eq!(file.process_rows[8].process, 1);
    assert_eq!(file.process_rows[8].usage.values[RESIDENT_BYTES], 102);
}

#[test]
fn sparse_network_rows_follow_their_processes_across_seconds() {
    // Read a measured zero and a partial reading separated by processes with no sample.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 3);
    second.tick.elapsed_ns = Some(1_000_000_000);
    second.network.push(NetworkRow::default());
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 2);
    let bytes = NetworkBytes {
        loopback_rx: 1,
        loopback_tx: 2,
        other_rx: 3,
        other_tx: 4,
        unknown_rx: 5,
        unknown_tx: u64::MAX,
        partial: true,
    };
    second.network.push(NetworkRow { row: 1, bytes });
    writer.append(&second, programs, &mut sink).unwrap();

    let (file, recovered) = read(&sink);

    assert!(!recovered.stopped_early);
    assert_eq!(
        file.network,
        [NetworkRow::default(), NetworkRow { row: 4, bytes }]
    );
}

#[test]
fn an_append_refuses_duplicate_network_rows_and_allows_a_retry() {
    // Change the gauge in the rejected second so any state left by it spoils the retry.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 1);
    writer.append(&second, programs, &mut sink).unwrap();
    second_at(&mut second, 1, 1);
    second.processes[0].usage.values[RESIDENT_BYTES] = 15;
    second.network.extend([NetworkRow::default(); 2]);

    let error = writer.append(&second, programs, &mut sink).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(writer.seconds(), 1);
    second.network.truncate(1);
    writer.append(&second, programs, &mut sink).unwrap();
    let (file, recovered) = read(&sink);
    assert!(!recovered.stopped_early);
    assert_eq!(file.process_rows[1].usage, second.processes[0].usage);
    assert_eq!(
        file.network,
        [NetworkRow {
            row: 1,
            ..NetworkRow::default()
        }]
    );
}

#[test]
fn invalid_network_targets_leave_only_the_last_whole_second_in_every_reader() {
    // Follow a valid reading with a malformed item in a separate checksummed piece.
    // Even readers that discard the network values must drop the whole second.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 3);
    second.tick.elapsed_ns = Some(1_000_000_000);
    second.network.push(NetworkRow::default());
    writer.append(&second, programs, &mut sink).unwrap();
    let prefix = writer.whole_length();
    second_at(&mut second, 1, 0);
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::for_recovery().unwrap();
    let mut tables = OpenTables::new();
    let mut chart = OpenRead::new();

    let mut with_suffix = |suffix: &[u8]| {
        let mut bytes = sink.clone();
        writer.mark();
        let records = &mut writer.records;
        records
            .item(&mut bytes, |out| {
                super::tick_encode(&second, out)?;
                // Three existing processes, then one missing its unique ID and one with PID zero.
                out.bytes(&[3, 10, 0, 1, 1, 0, 3, 0, 6, 1, 1, 0])?;
                out.bytes(&[7, 0, 8, 7, 1, 8, 7, 2, 8, 7, 3, 8, 7, 4, 8])?;
                out.bytes(&[11, 1, 1, 2, 3, 4, 5, 6, 0])
            })
            .unwrap();
        records.flush_piece(0, &mut bytes).unwrap();
        records.item(&mut bytes, |out| out.bytes(suffix)).unwrap();
        records.flush_piece(super::PIECE_LAST, &mut bytes).unwrap();
        bytes
    };

    let valid = with_suffix(&[11, 2, 0, 0, 0, 0, 0, 0, 1]);
    assert!(!reader.read(valid.as_slice(), &mut file).stopped_early);
    assert_eq!(file.network.len(), 3);
    assert!(file.network[2].bytes.partial);

    for suffix in [
        &[11, 0, 0, 0, 0, 0, 0, 0, 0][..], // out of order
        &[11, 1, 0, 0, 0, 0, 0, 0, 0],     // duplicate
        &[11, 3, 0, 0, 0, 0, 0, 0, 0],     // missing unique ID
        &[11, 4, 0, 0, 0, 0, 0, 0, 0],     // PID zero
        &[11, 5, 0, 0, 0, 0, 0, 0, 0],     // past the last process
        &[11, 2, 0, 0, 0, 0, 0, 0, 2],     // invalid partial flag
        &[11, 2, 0, 0, 0, 0, 0, 0],        // missing partial flag
        &[7, 0, 8],                        // process row after network
    ] {
        let bytes = with_suffix(suffix);

        let recovered = reader.read(bytes.as_slice(), &mut file);
        let sealed = reader.read_tables(bytes.as_slice(), &mut tables);
        let cached = reader.read_on(bytes.as_slice(), &mut chart);

        assert!(recovered.stopped_early, "suffix {suffix:?}");
        assert_eq!(recovered.whole_length, prefix);
        assert_eq!(file.network, [NetworkRow::default()]);
        assert_eq!(sealed, recovered);
        assert_eq!(cached, recovered);
        assert_eq!(chart.file().network.capacity(), 0);
    }
}

#[test]
fn an_append_refuses_network_rows_without_a_verified_process() {
    // Point at a row with an unusable PID, a missing unique ID or no process.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 1, 3);
    second.processes[0].identity.pid = -1;
    second.processes[1].identity.pid = 0;
    second.processes[2].identity.unique_id = 0;

    for row in 0..=3 {
        second.network.clear();
        second.network.push(NetworkRow {
            row,
            ..NetworkRow::default()
        });

        let error = writer.append(&second, programs, &mut sink).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(writer.seconds(), 0);
    }
}

#[test]
fn an_append_refuses_network_bytes_without_a_positive_interval() {
    // Use a verified process after a gap and with a clock that did not advance.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut sink = Vec::new();
    writer.begin(&header(), &mut sink).unwrap();
    second_at(&mut second, 0, 1);
    second.network.push(NetworkRow::default());

    for elapsed_ns in [None, Some(0)] {
        second.tick.elapsed_ns = elapsed_ns;

        let error = writer.append(&second, programs, &mut sink).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(writer.seconds(), 0);
    }
}

#[test]
fn a_reader_refuses_network_bytes_without_a_positive_interval() {
    // Write a literal process row and network reading under a valid checksum,
    // changing only the elapsed time between a gap, zero and one nanosecond.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    second_at(&mut second, 0, 1);
    let mut read_tick = |elapsed_ns| {
        let mut bytes = Vec::new();
        second.tick.elapsed_ns = elapsed_ns;
        writer.begin(&header(), &mut bytes).unwrap();
        writer.mark();
        writer
            .records
            .item(&mut bytes, |out| {
                super::tick_encode(&second, out)?;
                out.bytes(&[3, 10, 1, 1, 1, 0, 7, 0, 8])?;
                out.bytes(&[11, 0, 0, 0, 0, 0, 0, 0, 0])
            })
            .unwrap();
        writer
            .records
            .flush_piece(super::PIECE_LAST, &mut bytes)
            .unwrap();
        whole_read(&bytes).file().seconds.len()
    };

    assert_eq!(read_tick(Some(1)), 1);
    assert_eq!(read_tick(None), 0);
    assert_eq!(read_tick(Some(0)), 0);
}

fn journal_bytes(run: &[u8]) -> Vec<u8> {
    let mut records = super::RecordWriter::new();
    let mut bytes = Vec::new();
    let mut second = Second::new();
    second.tick.wall_ns = MINUTE_NS;
    second.tick.tick = 1;
    records.header(&header(), &mut bytes).unwrap();
    records
        .item(&mut bytes, |out| {
            super::tick_encode(&second, out)?;
            out.bytes(run)
        })
        .unwrap();
    records.flush_piece(super::PIECE_LAST, &mut bytes).unwrap();
    bytes
}

#[test]
fn a_journal_run_keeps_the_same_format_across_the_one_byte_limit() {
    // Compare the page with literal varints for PID versions encoded as 127 and 128.
    let mut page = Second::new();
    page.tick.wall_ns = MINUTE_NS;
    page.tick.tick = 1;
    let event = |number, pid_version| SecondEvent {
        number,
        identity: ProcessIdentity {
            pid: 1,
            unique_id: 2,
            pid_version,
            start_awake_ns: 3,
        },
        program: PROGRAM_UNREAD,
        kind: EventKind::Exec,
        exit: None,
    };
    page.events.extend([event(1, -64), event(2, 64)]);
    let mut bytes = Vec::new();

    super::JournalPageWriter::new()
        .write(&header(), &page, &programs, &mut bytes)
        .unwrap();

    assert_eq!(
        bytes,
        journal_bytes(&[13, 2, 1, 2, 4, 127, 6, 0, 2, 0, 0, 128, 1, 0, 0, 2])
    );
}

#[test]
fn only_a_journal_read_takes_a_run_of_events() {
    // Decode literal rows for a reused PID across the unsigned wrap, then
    // use the same reader on those bytes as an ordinary recording.
    let bytes = journal_bytes(&[13, 2, 42, 2, 3, 4, 5, 0, 2, 0, 6, 8, 10, 0, 1, 7]);
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::new();

    let page = reader.read_journal(&bytes[..], &mut file);

    assert!(!page.stopped_early);
    assert_eq!(file.events.len(), 2);
    assert_eq!(file.events[0].number, 42);
    assert_eq!(file.tables.processes[0].identity.unique_id, u64::MAX - 1);
    assert_eq!(file.events[1].number, 43);
    assert_eq!(file.events[1].coalition, 7);
    assert_eq!(
        file.tables.processes[1].identity,
        ProcessIdentity {
            pid: 1,
            unique_id: 1,
            pid_version: 4,
            start_awake_ns: 2,
        }
    );
    assert!(reader.read(&bytes[..], &mut file).stopped_early);
    assert!(file.events.is_empty());
}

#[test]
fn a_bad_run_leaves_no_events_or_processes_from_its_tick() {
    // Follow one complete exec with a second run under a valid checksum.
    for bad in [
        &[13, 0, 2][..],                // no rows
        &[13, 1, 2, 0, 0, 0, 0, 1, 2],  // unknown program
        &[13, 1, 2, 0, 0, 0, 0, 0, 1],  // missing coalition
        &[13, 1, 2, 0, 0, 0, 0, 0, 10], // exec with exit evidence
    ] {
        let bytes = journal_bytes(&[&[13, 1, 1, 2, 4, 2, 0, 0, 2][..], bad].concat());
        let mut file = DecodedFile::new();

        let page = OpenFileReader::new().read_journal(&bytes[..], &mut file);

        assert!(page.stopped_early);
        assert!(file.seconds.is_empty());
        assert!(file.tables.processes.is_empty());
        assert!(file.events.is_empty());
    }
}

#[test]
fn a_journal_writer_refuses_another_minute_and_an_oversized_program() {
    // Retry each invalid input on the same writer and check its next page.
    let mut page = Second::new();
    page.tick.tick = 1;
    page.events.push(SecondEvent {
        exit: None,
        number: 1,
        kind: EventKind::Exec,
        identity: identity(1),
        program: 0,
    });
    let mut writer = super::JournalPageWriter::new();
    let long = |_: u32| Program {
        executable_name: &[b'x'; super::NAME_BYTES_MAX + 1],
        app_path: None,
    };

    let minute = writer.write(&header(), &page, &programs, &mut io::sink());
    page.tick.wall_ns = MINUTE_NS;
    let name = writer.write(&header(), &page, &long, &mut io::sink());
    let mut bytes = Vec::new();
    writer
        .write(&header(), &page, &programs, &mut bytes)
        .unwrap();

    assert!(minute.is_err());
    assert!(name.is_err());
    let mut file = DecodedFile::new();
    assert!(
        !OpenFileReader::new()
            .read_journal(&bytes[..], &mut file)
            .stopped_early
    );
    assert_eq!(file.tables.programs.len(), 1);
    assert_eq!(file.tables.program_text, programs(0).executable_name);
}

#[test]
fn leaving_out_a_program_does_not_make_an_inconsistent_exit_valid() {
    // Fill the text table, then supply a program for an exit with no known image.
    let (source, _) = read(&exit_fixture(15, 9));
    let mut page = Second::new();
    page.tick = source.tables.ticks[0];
    let long = |_: u32| Program {
        executable_name: &[b'x'; 2048],
        app_path: Some(&[b'y'; 2048]),
    };
    let full = u32::try_from(super::PROGRAM_TEXT_BYTES_MAX / 4096).unwrap();
    for program in 0..=full {
        page.events.push(SecondEvent {
            exit: None,
            number: u64::from(program) + 1,
            kind: EventKind::Exec,
            identity: source.tables.processes[0].identity,
            program,
        });
    }
    let last = page.events.last_mut().unwrap();
    last.kind = EventKind::Exit(ExitNoticed::OnExit);
    last.exit = source.events[1].exit;
    last.exit.as_mut().unwrap().image = Err(ProgramUnavailable::Gone);
    let mut writer = super::JournalPageWriter::new();

    let result = writer.write(&header(), &page, &long, &mut io::sink());

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    page.events.last_mut().unwrap().program = PROGRAM_UNREAD;
    writer
        .write(&header(), &page, &long, &mut io::sink())
        .unwrap();
}
