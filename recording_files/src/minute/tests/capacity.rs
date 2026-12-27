use std::num::NonZeroU64;

use super::{
    DecodedFile, FACTS_TWO_LEVELS, MINUTE, MINUTE_NS, MinuteEncoder, MinuteFile, OpenFileReader,
    OpenFileWriter, OpenHeader, OpenTables, ProcessIdentity, Second, SecondEvent,
    allocator_calls_in, programs,
};
use crate::bounds::{EVENTS_MAX, SECOND_EVENTS_MAX};
use crate::exit::{ExitCPU, ExitEvidence, FinalCPU, Image, Parent};
use crate::open_file::Appended;
use crate::second::{EventKind, ExitNoticed};

#[test]
fn the_widest_network_readings_fill_a_part_without_allocating_during_append_or_seal() {
    // Fill each tick up to its process limit, then the part up to its row limit. Read back
    // the sealed detail and check every row, including those spanning open-file pieces.
    use crate::bounds::{PROCESS_ROWS_MAX, SECOND_PROCESSES_MAX};
    use crate::second::{NetworkBytes, NetworkRow};
    let bytes = NetworkBytes {
        loopback_rx: u64::MAX,
        loopback_tx: u64::MAX,
        other_rx: u64::MAX,
        other_tx: u64::MAX,
        unknown_rx: u64::MAX,
        unknown_tx: u64::MAX,
        partial: true,
    };
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::with_capacity(32 << 20);
    let mut sealed = Vec::with_capacity(32 << 20);
    let mut encoder = MinuteEncoder::for_sealing().unwrap();
    let mut reader = OpenFileReader::for_sealing().unwrap();
    let mut tables = OpenTables::for_sealing().unwrap();
    let header = OpenHeader {
        wall_minute: MINUTE,
        boot: 1,
        run: [3; 16],
        part: 0,
        retention_offset_ns: 0,
        facts: &FACTS_TWO_LEVELS,
    };
    writer.begin(&header, &mut open).unwrap();
    programs(0);

    let calls = allocator_calls_in(|| {
        for (tick, start) in (0_u64..).zip((0..PROCESS_ROWS_MAX).step_by(SECOND_PROCESSES_MAX)) {
            let count = (PROCESS_ROWS_MAX - start).min(SECOND_PROCESSES_MAX);
            super::second_at(&mut second, tick, u64::try_from(count).unwrap());
            second.tick.elapsed_ns = Some(1_000_000_000);
            second
                .network
                .extend((0..u32::try_from(count).unwrap()).map(|row| NetworkRow { row, bytes }));
            assert!(matches!(
                writer.append(&second, programs, &mut open).unwrap(),
                Appended::Written
            ));
        }
        assert!(
            !reader
                .read_tables(open.as_slice(), &mut tables)
                .stopped_early
        );
        encoder
            .encode_open(&tables, &mut reader, open.as_slice(), 1234, &mut sealed)
            .unwrap();
    });

    assert_eq!(calls, 0);
    let mut file = DecodedFile::for_detail();
    let mut minute = MinuteFile::read(sealed.as_slice()).unwrap();
    minute
        .decode_processes(sealed.as_slice(), &mut file)
        .unwrap();
    assert_eq!(file.network.len(), PROCESS_ROWS_MAX);
    for (row, reading) in (0_u32..).zip(&file.network) {
        assert_eq!(*reading, NetworkRow { row, bytes });
    }
}

#[test]
fn the_widest_exits_fit_a_whole_part_without_allocating_during_append_or_seal() {
    // Goal: a run with only exits still keeps every field at the file limit.
    // Method: fill the event and identity tables in full ticks, stream the seal and
    // compare each decoded measurement with the generated source.
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::with_capacity(32 << 20);
    let mut sealed = Vec::with_capacity(32 << 20);
    let mut encoder = MinuteEncoder::for_sealing().unwrap();
    let mut reader = OpenFileReader::for_sealing().unwrap();
    let mut tables = OpenTables::for_sealing().unwrap();
    let header = OpenHeader {
        wall_minute: MINUTE,
        boot: 1,
        run: [3; 16],
        part: 0,
        retention_offset_ns: 0,
        facts: &FACTS_TWO_LEVELS,
    };
    writer.begin(&header, &mut open).unwrap();
    programs(0);

    let calls = allocator_calls_in(|| {
        for (tick, start) in (0_u64..).zip((0..EVENTS_MAX).step_by(SECOND_EVENTS_MAX)) {
            second.clear();
            second.tick.wall_ns = MINUTE_NS + tick * 1_000_000_000;
            second.tick.tick = (1 << 63) + tick;
            let end = (start + SECOND_EVENTS_MAX).min(EVENTS_MAX);
            second.events.extend((start..end).map(exit_at));
            assert!(matches!(
                writer.append(&second, programs, &mut open).unwrap(),
                Appended::Written
            ));
        }
        assert!(matches!(
            writer.append(&second, programs, &mut open).unwrap(),
            Appended::NewPartNeeded
        ));
        // Start with just the retained pages so the largest tables must take their room back.
        reader.release().unwrap();
        for result in tables.release().into_iter().chain(encoder.release()) {
            result.unwrap();
        }
        let recovered = reader.read_tables(open.as_slice(), &mut tables);
        assert!(!recovered.stopped_early);
        encoder
            .encode_open(&tables, &mut reader, open.as_slice(), 1234, &mut sealed)
            .unwrap();
    });

    assert_eq!(calls, 0);
    let mut file = DecodedFile::new();
    let mut minute = MinuteFile::read(sealed.as_slice()).unwrap();
    minute.decode_whole(sealed.as_slice(), &mut file).unwrap();
    assert_eq!(file.events.len(), EVENTS_MAX);
    assert_eq!(sealed, super::sealed(&file));
    assert_exits_kept(&file);
}

/// Checks that `file` holds every exit `exit_at` gives.
fn assert_exits_kept(file: &DecodedFile) {
    // Each exit is of a process of a lower ID than the one before, so the minute keeps those of a
    // tick the other way round, numbered in the order it keeps them in.
    for (start, second) in (0..EVENTS_MAX)
        .step_by(SECOND_EVENTS_MAX)
        .zip(&file.seconds)
    {
        let range = second.events.clone();
        let count = usize::try_from(range.end - range.start).unwrap();
        assert_eq!(count, SECOND_EVENTS_MAX.min(EVENTS_MAX - start));
        for place in 0..count {
            let event = &file.events[start + place];
            let expected = exit_at(start + count - 1 - place);
            assert_eq!(event.exit, expected.exit, "event {place} from {start}");
            assert_eq!(event.number, u64::try_from(start + place).unwrap() + 1);
        }
    }
}

fn exit_at(index: usize) -> SecondEvent {
    let number = u64::try_from(index).unwrap() + 1;
    let unique_id = u64::MAX - number;
    let start = u64::MAX - number - 1;
    let identity = ProcessIdentity {
        pid: i32::try_from(index % SECOND_EVENTS_MAX).unwrap() + 1,
        unique_id,
        pid_version: i32::MIN,
        start_awake_ns: start,
    };
    let evidence = ExitEvidence {
        watched_unique_id: NonZeroU64::new(unique_id),
        pid_version: Some(identity.pid_version),
        parent: Some(Parent {
            unique_id: NonZeroU64::MAX,
            original_pid_version: i32::MAX,
        }),
        exit_awake_ns: Ok(u64::MAX),
        cpu: ExitCPU::Verified(FinalCPU {
            user_ns: Some(u64::MAX - number),
            system_ns: Some(u64::MAX),
            start_awake_ns: Some(start),
        }),
        image: Ok(Image {
            first_tick: 1 << 63,
            last_tick: 1 << 63,
        }),
    };

    SecondEvent {
        number,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity,
        program: 0,
        exit: Some(evidence),
    }
}
