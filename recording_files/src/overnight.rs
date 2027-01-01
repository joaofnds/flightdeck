//! A sealed, synthetic transfer incident and the next observation six hours later.
use std::io;
use std::path::Path;

use model::programs::Program;

use crate::bounds::FACTS_BYTES_MAX;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::facts::{Facts, Level, facts_encode};
use crate::lifecycle::Recording;
use crate::machine::code;
use crate::minute::MinuteEncoder;
use crate::names::{date_name, minute_name};
use crate::open_file::{Appended, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::second::{
    Absence, Attribution, DISK_WRITTEN_BYTES, MachineValue, NetworkBytes, NetworkRow,
    PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Series, Tick, USER_NS, Usage,
    process_gauge,
};

const SECOND_NS: u64 = 1_000_000_000;
const SIX_HOURS: u64 = 6 * 3_600;
// Floor to the last whole second whose anchor fits the signed clock.
const LAST_INCIDENT: u64 = i64::MAX.unsigned_abs() / SECOND_NS - SIX_HOURS;
const PROGRAMS: [&[u8]; 6] = [
    b"Upload",
    b"Download",
    b"Local",
    b"Copy",
    b"Brief",
    b"Replacement",
];

/// Create a new trial named `files`. The chosen wall second is tick two.
/// If the minute starts there, tick one occupies a separate minute file.
pub fn write(path: &Path, second: u64) -> io::Result<()> {
    if !(2..=LAST_INCIDENT).contains(&second) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let boot = second.strict_sub(2);
    let facts = Facts {
        levels: Some([
            Level {
                name: b"Super",
                logical_cpus: 1,
            },
            Level {
                name: b"Performance",
                logical_cpus: 1,
            },
        ]),
        boot_wall_ns: Some(boot.strict_mul(SECOND_NS)),
        ..Facts::default()
    };
    let mut bytes = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut bytes)?;
    let offset =
        i64::try_from(boot.strict_mul(SECOND_NS)).map_err(|_| io::ErrorKind::InvalidInput)?;
    let recording = Recording::create_trial(path).map_err(io::Error::other)?;
    let root = Directory::open(recording.path())?;
    let times = [
        second.strict_sub(1),
        second,
        second.strict_add(1),
        second.strict_add(SIX_HOURS),
    ];
    let mut encoder = MinuteEncoder::new();
    let mut sample = Second::new();
    // Floor each wall time to the UTC minute that owns it.
    for (part, minute) in times
        .chunk_by(|left, right| left / 60 == right / 60)
        .enumerate()
    {
        let header = OpenHeader {
            run: [7; 16],
            part: u32_from_usize(part),
            wall_minute: minute[0] / 60,
            boot: 1,
            retention_offset_ns: offset,
            facts: &bytes[..length],
        };
        let mut writer = OpenFileWriter::new();
        let mut open = Vec::new();
        writer.begin(&header, &mut open)?;
        for &wall in minute {
            write_sample(&mut sample, wall, boot);
            if let Appended::NewPartNeeded = writer.append(&sample, write_program, &mut open)? {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        let stamp = minute[minute.len().strict_sub(1)];
        write_minute(&root, &header, &open, stamp, &mut encoder)?;
    }
    Ok(())
}

fn write_program(entry: u32) -> Program<'static> {
    Program {
        executable_name: PROGRAMS[usize_from_u32(entry)],
        app_path: None,
    }
}

fn write_minute(
    root: &Directory,
    header: &OpenHeader<'_>,
    open: &[u8],
    stamp: u64,
    encoder: &mut MinuteEncoder,
) -> io::Result<()> {
    let mut reader = OpenFileReader::new();
    let mut tables = OpenTables::new();
    let recovered = reader.read_tables(open, &mut tables);
    if !recovered.header || recovered.stopped_early || recovered.unreadable.is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let day = date_name(header.wall_minute / 1_440); // floors to the UTC day
    match root.make_directory(&day) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        result => result?,
    }
    let directory = root.open_real_directory(&day)?;
    let name = minute_name(header.wall_minute, header.run, header.part, stamp);
    let mut file = directory.create_file(&name)?;
    encoder.encode_open(&tables, &mut reader, open, stamp, &mut file)?;
    Ok(())
}

fn write_sample(second: &mut Second, wall: u64, boot: u64) {
    second.clear();
    let tick = wall.strict_sub(boot);
    let continuous_ns = tick.strict_mul(SECOND_NS);
    second.tick = Tick {
        tick,
        wall_ns: wall.strict_mul(SECOND_NS),
        continuous_ns,
        awake_ns: continuous_ns,
        elapsed_ns: matches!(tick, 2 | 3).then_some(SECOND_NS),
        sources: 0,
    };
    write_sample_machine(second, tick);
    let programs = if tick <= 2 { 0_u16..5 } else { 5..6 };
    for entry in programs {
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = 10_000_000;
        // The lifetime spans an exec. Only the process can claim this write.
        let across_exec = tick == 2 && entry == 3;
        if across_exec {
            values[DISK_WRITTEN_BYTES] = 8192;
        }
        let mut usage = Usage::read(values);
        if tick != 2 {
            for field in (0..PROCESS_READINGS).filter(|&field| !process_gauge(field)) {
                usage.withhold(field, Absence::NoBaseline);
            }
        }
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: if entry == 5 {
                    101
                } else {
                    101_i32.strict_add(i32::from(entry))
                },
                unique_id: 1001_u64.strict_add(u64::from(entry)),
                pid_version: if across_exec || tick > 3 { 2 } else { 1 },
                start_awake_ns: if entry == 5 { 2_500_000_000 } else { 1 },
            },
            program: u32::from(entry),
            usage,
            attribution: if across_exec {
                Attribution::WithheldAcrossExec
            } else {
                Attribution::App
            },
        });
    }
    if tick == 3 {
        // The replacement execs between the sweep and the second observation.
        let mut changed = second.processes[0];
        changed.identity.pid_version = 2;
        second.processes.push(changed);
    }
    if tick == 2 {
        write_sample_network(second);
    }
}

fn write_sample_machine(second: &mut Second, tick: u64) {
    for (name, value) in [
        ("cpu_user_ticks", 10),
        ("cpu_system_ticks", 5),
        ("cpu_nice_ticks", 0),
        ("cpu_idle_ticks", 85),
    ] {
        for instance in 0..2 {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(name),
                    instance,
                },
                value,
            });
        }
    }
    // Interface counters include overhead and background traffic. They cannot
    // serve as a baseline for reconciling socket bytes.
    for (name, value) in [
        ("interface_received_bytes", 7_900),
        ("interface_sent_bytes", 9_800),
    ] {
        second.machine.push(MachineValue {
            series: Series {
                reading: code(name),
                instance: 0,
            },
            value: if tick == 2 { value } else { 0 },
        });
    }
}

fn write_sample_network(second: &mut Second) {
    let idle = NetworkBytes::default();
    let traffic = [
        NetworkBytes {
            other_rx: 100,
            other_tx: 9000,
            ..idle
        },
        NetworkBytes {
            other_rx: 7000,
            other_tx: 200,
            ..idle
        },
        NetworkBytes {
            loopback_rx: 600,
            loopback_tx: 600,
            ..idle
        },
        idle,
        NetworkBytes {
            unknown_rx: 11,
            unknown_tx: 22,
            partial: true,
            ..idle
        },
    ];
    assert_eq!(traffic.len(), second.processes.len());
    for (row, bytes) in traffic.into_iter().enumerate() {
        second.network.push(NetworkRow {
            row: u32_from_usize(row),
            bytes,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::write;
    use crate::apps::KeyKind;
    use crate::directory::tests::Scratch;
    use crate::level::Level;
    use crate::lines::Line;
    use crate::read::incident::{Incident, Record, Selection};
    use crate::read::{Points, Reader};
    use crate::second::{DISK_WRITTEN_BYTES, NetworkBytes};

    #[test]
    fn the_incident_stands_on_the_chart_with_independent_interface_readings() {
        // Read a spike crossing midnight from the same sealed files the dashboard reads.
        // Check the chart values and the exact place that a hold needs.
        let scratch = Scratch::new("overnight-chart");
        let path = scratch.0.join("files");
        let incident = 1_800_057_599;
        write(&path, incident).unwrap();
        let mut points = Points::new(&[Line::CpuBusy, Line::NetworkReceived, Line::NetworkSent]);
        Reader::new()
            .read_at(
                &path,
                incident - 1..incident + 2,
                Level::Second,
                &mut points,
            )
            .unwrap();
        assert_eq!(points.count(), 3);
        assert_eq!(points.wall_second(1), incident);
        assert_eq!(points.place(1).boot, 1);
        assert_eq!(points.place(1).run, [7; 16]);
        assert_eq!(points.value(1, Line::CpuBusy), Some(15.0));
        assert_eq!(points.value(1, Line::NetworkReceived), Some(7_900.0));
        assert_eq!(points.value(1, Line::NetworkSent), Some(9_800.0));
        assert_eq!(points.value(2, Line::NetworkSent), Some(0.0));
    }

    #[test]
    fn a_reused_pid_has_none_of_the_previous_owners_traffic_six_hours_later() {
        // Goal: a reader can reach both owners across midnight.
        // Method: read the sealed upload and then the newest tick in the recording.
        let scratch = Scratch::new("overnight");
        let path = scratch.0.join("files");
        let incident = 1_800_057_599;
        let latest = incident + 21_600;

        write(&path, incident).unwrap();

        assert_eq!(
            Reader::new().newest_second(&path, latest + 1),
            Ok(Some(latest))
        );
        let read = |second: u64, name: &'static [u8]| {
            let selection = Selection {
                kind: KeyKind::Executable,
                app: name,
                executable: name,
                seconds: second..second + 1,
                held: None,
            };
            let mut query = Incident::open(&path, selection).unwrap();
            for _ in 0..query.pages_max() {
                let page = query.page().unwrap();
                if let Some(row) = page.rows.into_iter().next() {
                    return row;
                }
                query = page.continuation.unwrap();
            }
            panic!("missing observation");
        };
        let upload = read(incident, b"Upload");
        assert_eq!(upload.place.tick, 2);
        assert_eq!(upload.place.part, 0);
        assert_eq!(upload.identity.unique_id, 1001);
        assert_eq!(upload.network.unwrap().other_tx, 9_000);
        let download = read(incident, b"Download");
        assert_eq!(download.network.unwrap().other_rx, 7_000);
        let local = read(incident, b"Local").network.unwrap();
        assert_eq!(local.loopback_tx, 600);
        assert_eq!(local.loopback_rx, 600);
        let copy = read(incident, b"Copy");
        assert_eq!(copy.network, Some(NetworkBytes::default()));
        let Record::Sample { usage, .. } = copy.record else {
            panic!("expected a sample of the copy");
        };
        assert_eq!(usage.values[DISK_WRITTEN_BYTES], 8_192);
        let brief = read(incident, b"Brief").network.unwrap();
        assert!(brief.partial);
        assert_eq!(brief.unknown_rx, 11);
        assert_eq!(brief.unknown_tx, 22);
        let replacement = read(latest, b"Replacement");
        assert_eq!(replacement.identity.pid, upload.identity.pid);
        assert_ne!(replacement.identity.unique_id, upload.identity.unique_id);
        assert_eq!(replacement.network, None);
        let Record::Sample { usage, .. } = replacement.record else {
            panic!("expected a sample of the replacement");
        };
        assert!(!usage.has(DISK_WRITTEN_BYTES));
    }
}
