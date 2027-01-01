//! What each process received and sent on the interfaces that leave the Mac, and the files
//! Flightdeck 0.8.30 wrote, which hold none of it.
use super::groups::group_seconds_of;
use super::{DecodedFile, MinuteFile, OpenFileReader, open_minute_with, sealed};
use crate::second::{
    Absence, COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES, DISK_READ_BYTES,
    FASTEST_NS, FOOTPRINT_BYTES, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, RESIDENT_BYTES,
    Second, THREADS, USER_NS,
};
use crate::steps::MEMORY_STEP_BYTES;
use crate::summary::{AppSecond, measure_named};
use crate::test_files::{NO_NETWORK_MINUTE, NO_NETWORK_OPEN};

/// The App and the executable of process 2, which has a program of its own.
const TOOL: (&[u8], &[u8]) = (b"tool-1", b"tool-1");
/// The program of the coalition of the download below, whose processes macOS refuses.
const DAEMON: (&[u8], &[u8]) = (b"tool-5", b"tool-5");
const DAEMON_PROGRAM: u32 = 5;

/// What the four processes of the two files Flightdeck 0.8.30 wrote read at second `offset`. The
/// last process ends in the last second, with its memory and threads gone.
fn before_the_network(offset: u64, second: &mut Second) {
    let offset = i64::try_from(offset).unwrap();
    for (process, row) in (1_i64..).zip(&mut second.processes) {
        row.usage.values[FASTEST_NS] = offset * process * 100_000;
        row.usage.values[DISK_READ_BYTES] = offset * process * 4_096;
        row.usage.values[FOOTPRINT_BYTES] = (10 * process + offset) * MEMORY_STEP_BYTES;
        row.usage.values[THREADS] = process + offset % 2;
    }
    if offset == 7 {
        let usage = &mut second.processes.last_mut().unwrap().usage;
        usage.withhold(USER_NS, Absence::ExitUnknown);
        for gauge in [RESIDENT_BYTES, FOOTPRINT_BYTES, THREADS] {
            usage.withhold(gauge, Absence::Gone);
        }
    }
}

/// The same seconds as today's recorder keeps them, but for the network, which nobody read.
fn read_without_network() -> DecodedFile {
    let mut file = open_minute_with(8, 4, before_the_network);
    for row in &mut file.process_rows {
        for reading in [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES] {
            row.usage.withhold(reading, Absence::NoBaseline);
        }
    }
    for row in &mut file.coalition_rows {
        for reading in [
            COALITION_NETWORK_RECEIVED_BYTES,
            COALITION_NETWORK_SENT_BYTES,
        ] {
            row.usage.withhold(reading, Absence::NoBaseline);
        }
    }
    file
}

fn assert_same_rows(one: &DecodedFile, other: &DecodedFile) {
    assert!(one.process_rows.iter().eq(other.process_rows.iter()));
    assert!(one.coalition_rows.iter().eq(other.coalition_rows.iter()));
}

/// Six seconds of three processes, of which the second receives 1,000 bytes more each second and
/// sends 10, and of a coalition of program 5 that does the same. Nobody read the network of either
/// in the last.
fn open_minute_of_a_download() -> DecodedFile {
    open_minute_with(6, 3, |offset, second| {
        let received = i64::try_from(offset).unwrap() * 1_000;
        let coalition = &mut second.coalitions[0];
        coalition.program = DAEMON_PROGRAM;
        let (process, coalition) = (&mut second.processes[1].usage, &mut coalition.usage);
        process.values[NETWORK_RECEIVED_BYTES] = received;
        process.values[NETWORK_SENT_BYTES] = 10;
        coalition.values[COALITION_NETWORK_RECEIVED_BYTES] = received;
        coalition.values[COALITION_NETWORK_SENT_BYTES] = 10;
        if offset == 5 {
            process.withhold(NETWORK_RECEIVED_BYTES, Absence::NoBaseline);
            process.withhold(NETWORK_SENT_BYTES, Absence::NoBaseline);
            coalition.withhold(COALITION_NETWORK_RECEIVED_BYTES, Absence::NoBaseline);
            coalition.withhold(COALITION_NETWORK_SENT_BYTES, Absence::NoBaseline);
        }
    })
}

/// What the App `app` read in each second of the minute `bytes` under the measure named `name`.
fn read_under(bytes: &[u8], app: (&[u8], &[u8]), name: &str) -> Vec<AppSecond> {
    let seconds = group_seconds_of(bytes, app, measure_named(name).unwrap());
    seconds.into_iter().map(|(_second, read)| read).collect()
}

const UNREAD: AppSecond = AppSecond {
    known_sum: 0,
    known: 0,
    unknown: 1,
};

#[test]
fn an_app_s_second_holds_what_its_processes_received_and_sent() {
    // Goal: a graph of who uses the network draws the bytes each way, and both together, also of a
    // program such as `mDNSResponder`, whose processes macOS refuses.
    // Method: seal a minute of a process and a coalition that receive more each second, and read
    // the App of each.
    let bytes = sealed(&open_minute_of_a_download());

    let read = |sum: fn(i64) -> i64| {
        let mut seconds: Vec<_> = (0..5)
            .map(|second| AppSecond {
                known_sum: sum(second),
                known: 1,
                unknown: 0,
            })
            .collect();
        seconds.push(UNREAD);
        seconds
    };
    let received = read(|second| second * 1_000);
    let both = read(|second| second * 1_000 + 10);
    for app in [TOOL, DAEMON] {
        let under = |name| read_under(&bytes, app, name);
        assert_eq!(under("network_received_bytes"), received);
        assert_eq!(under("network_sent_bytes"), read(|_| 10));
        assert_eq!(under("network_bytes"), both);
    }
}

#[test]
fn an_open_file_of_an_older_version_keeps_its_readings_and_holds_no_network() {
    // Goal: the minute an update finds half written is kept, each reading in its own place.
    // Method: read an open file Flightdeck 0.8.30 wrote beside the same seconds written today.
    let mut file = DecodedFile::new();

    let read = OpenFileReader::new().read(NO_NETWORK_OPEN, &mut file);

    assert!(!read.stopped_early);
    assert_eq!(file.process_rows.len(), 32);
    assert_same_rows(&file, &read_without_network());
}

#[test]
fn a_minute_of_an_older_version_keeps_its_readings_and_holds_no_network() {
    // Goal: an update loses nothing of the recording it finds, nor says of a process's memory what
    // the file says of its network.
    // Method: read a minute Flightdeck 0.8.30 sealed beside the same seconds written today.
    let mut file = DecodedFile::new();

    let mut minute = MinuteFile::read(NO_NETWORK_MINUTE).unwrap();
    minute.decode_whole(NO_NETWORK_MINUTE, &mut file).unwrap();

    assert_eq!(file.process_rows.len(), 32);
    assert_same_rows(&file, &read_without_network());
}

#[test]
fn a_minute_of_an_older_version_says_nobody_read_who_used_the_network() {
    // Goal: an update draws the time before it as not recorded, never as an idle network.
    // Method: read an App of a minute Flightdeck 0.8.30 sealed under each measure of the network.
    for name in [
        "network_bytes",
        "network_received_bytes",
        "network_sent_bytes",
    ] {
        assert_eq!(read_under(NO_NETWORK_MINUTE, TOOL, name), [UNREAD; 8]);
    }
}
