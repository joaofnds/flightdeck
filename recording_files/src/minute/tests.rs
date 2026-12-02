use std::sync::LazyLock;

use model::programs::Program;

use super::{MinuteEncoder, MinuteFile, SPANS};
use crate::allocator_count::allocator_calls_in;
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use crate::second::{
    Absence, Attribution, EventKind, Label, MachineValue, PROCESS_READINGS, ProcessIdentity,
    RESIDENT_BYTES, Second, SecondCoalition, SecondEvent, SecondProcess, Series, THREADS, Tick,
    USER_NS, Usage,
};
use crate::summary::Name;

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
/// `offset` ms of CPU times its id plus one, with whole-Mac readings, a coalition and, at the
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
    for unique_id in 0..processes {
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = i64::try_from(offset * 1_000_000 * (unique_id + 1)).unwrap();
        values[RESIDENT_BYTES] =
            i64::try_from((unique_id + 1) << 20).unwrap() + i64::try_from(offset).unwrap();
        values[THREADS] = 3;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: i32::try_from(unique_id).unwrap() + 100,
                unique_id,
                pid_version: 2,
                start_awake_ns: 7_000_000_000 + unique_id,
            },
            program: u32::try_from(unique_id % 14).unwrap(),
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
    }
    second.coalitions.push(SecondCoalition {
        coalition: 5,
        usage: Usage::read(
            [0, 0, offset * 7, 0, 0, 0, 0, 0, 0].map(|value| i64::try_from(value).unwrap()),
        ),
    });
    if offset == 10 {
        second.events.push(SecondEvent {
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
    let mut writer = OpenFileWriter::new();
    let mut second = Second::new();
    let mut bytes = Vec::new();
    let header = OpenHeader {
        run: [9; 16],
        part: 4,
        wall_minute: MINUTE,
        boot: 77,
        retention_offset_ns: 12,
        facts: b"facts",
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
        for instance in 4..4 + series {
            second.machine.push(MachineValue {
                series: Series {
                    reading: CPU_USER.reading,
                    instance,
                },
                value: i64::from(instance),
            });
        }
        writer.append(&second, programs, &mut bytes).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(bytes.as_slice(), &mut file);
    file
}

fn sealed(file: &DecodedFile) -> Vec<u8> {
    let mut bytes = Vec::new();
    MinuteEncoder::new()
        .encode(file, 1_234, &mut bytes)
        .unwrap();
    bytes
}

#[test]
fn a_sealed_minute_reads_back_as_its_open_file_held_it() {
    // Goal: a seal loses nothing: every second, reading, absence, attribution, identity and
    // event of the open file reads back from the minute file.
    // Method: seal a minute of sixty seconds of twelve processes and compare the whole minute
    // read back with the open file read back.
    let open = open_minute(60, 12);
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut read = DecodedFile::new();

    minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

    assert_eq!(read.seconds, open.seconds);
    assert_eq!(read.process_rows, open.process_rows);
    assert_eq!(read.coalition_rows, open.coalition_rows);
    assert_eq!(read.machine, open.machine);
    assert_eq!(read.events, open.events);
    assert_eq!(read.processes, open.processes);
    assert_eq!(read.programs, open.programs);
    assert_eq!(read.program_text, open.program_text);
    assert_eq!(read.labels, open.labels);
    assert_eq!(read.label_text, open.label_text);
    assert_eq!(read.coalitions, open.coalitions);
    assert_eq!(
        (
            read.run,
            read.part,
            read.wall_minute,
            read.boot,
            read.retention_offset_ns,
            read.facts.as_slice()
        ),
        ([9; 16], 4, MINUTE, 77, 12, &b"facts"[..])
    );
    assert_eq!(minute.header.stamp, 1_234);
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
        .machine_summaries(bytes.as_slice(), CPU_USER.reading)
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

#[test]
fn a_seal_allocates_nothing() {
    // Goal: the collector seals every minute, so a seal may not allocate (coding-style.md,
    // Memory).
    // Method: make the encoder and an output with room for the file, then count the allocator's
    // calls over two seals of a minute of a thousand processes.
    let open = open_minute(60, 1_000);
    let mut encoder = MinuteEncoder::new();
    let mut bytes = vec![0_u8; 64 << 20];

    let calls = allocator_calls_in(|| {
        for _seal in 0..2 {
            encoder.encode(&open, 9, &mut bytes).unwrap();
        }
    });

    assert_eq!(calls, 0);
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
    let cpu = ids::machine_summary(ids::TEN_SECONDS, CPU_USER.reading);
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
    column.id = ids::machine_summary(ids::TEN_SECONDS, POWER);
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

                let summaries = minute.machine_summaries(bytes.as_slice(), POWER);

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
        ids::app_summary(ids::TEN_SECONDS, 0),
        ids::group_summary(ids::TEN_SECONDS, 0),
        ids::machine_summary(ids::TEN_SECONDS, CPU_USER.reading),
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
    let cpu = ids::machine_summary(ids::TEN_SECONDS, CPU_USER.reading);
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

    let summaries = minute.machine_summaries(bytes.as_slice(), CPU_USER.reading);

    assert!(summaries.is_err());
}
