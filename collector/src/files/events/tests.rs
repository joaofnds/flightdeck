use super::*;
use crate::tracker::{Event, EventObservation, stream};
use recording_files::facts::{Facts, facts_encode};
use recording_files::names::open_name;
use recording_files::open_file::{DecodedFile, OpenFileReader};
use std::fs::File;

#[test]
fn the_writer_reuses_one_block_before_the_cut_and_publishes_the_whole_burst() {
    // Withhold the sweep until the writer has returned five full blocks.
    // Read every event back across a quiet tick and a part change.
    let recording = trial("burst");
    let (mut capture, blocks) = stream::channel(1).unwrap();
    let mut writer = start(&recording, blocks);

    let total = 21_282;
    for number in 1..=total {
        send_exec(&mut capture, number);
        if number % BLOCK_EVENTS == 0 {
            wait_for_return(&capture);
        }
    }
    assert_eq!(
        std::fs::read_dir(recording.path().join("trial-events"))
            .unwrap()
            .count(),
        0
    );
    submit(&mut writer, &mut capture, 1, 0).unwrap();
    submit(&mut writer, &mut capture, 2, 0).unwrap();
    send_exec(&mut capture, 1);
    submit(&mut writer, &mut capture, 3, 1).unwrap();
    writer.finish().unwrap();

    check(&recording, 1, 0, total, 0);
    check(&recording, 2, 0, 0, total);
    check(&recording, 3, 1, 1, total);
}

pub(super) fn trial(name: &str) -> Arc<Recording> {
    let root = scratch::directory().join(format!("event-writer-{name}"));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("files");
    Arc::new(Recording::create_trial(&path).unwrap())
}

fn send_exec(capture: &mut stream::Capture, pid: usize) {
    let event = Event::Exec {
        pid: i32::try_from(pid).unwrap(),
    };
    capture.observe(&EventObservation::from(event)).unwrap();
}

fn wait_for_return(capture: &stream::Capture) {
    for _ in 0..5000 {
        if capture.recycled() {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("writer did not recycle the full block");
}

fn start(recording: &Arc<Recording>, blocks: Blocks) -> Writer {
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        facts: &facts[..length],
        retention_offset_ns: 0,
    };
    Writer::spawn(
        recording,
        &start,
        12_000,
        |_: u32| -> model::programs::Program<'static> { panic!("unexpected name") },
        blocks,
    )
    .unwrap()
}

fn position(tick: u64, part: u32) -> AppendPosition {
    AppendPosition {
        run: [3; 16],
        part: Some(part),
        boot: 1,
        tick,
    }
}

fn queue(writer: &Writer, capture: &mut stream::Capture, tick: u64, part: u32) -> io::Result<()> {
    let mut sweep = writer.acquire()?;
    let now = tick * 1_000_000_000;
    sweep.boundary = Some(Boundary {
        position: position(tick, part),
        tick: Tick {
            tick,
            wall_ns: now,
            continuous_ns: now,
            awake_ns: now,
            elapsed_ns: None,
            sources: 0,
        },
        interval: capture.cut()?,
    });
    writer.send(sweep)
}

fn submit(
    writer: &mut Writer,
    capture: &mut stream::Capture,
    tick: u64,
    part: u32,
) -> io::Result<()> {
    queue(writer, capture, tick, part)?;
    wait_for_tick(writer, tick)
}

fn wait_for_tick(writer: &Writer, tick: u64) -> io::Result<()> {
    for _ in 0..5000 {
        if writer.names.lock().unwrap().tick == tick {
            return Ok(());
        }
        if writer.handle.as_ref().unwrap().is_finished() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn check(recording: &Recording, tick: u64, part: u32, count: usize, before: usize) {
    let name = open_name(0, [3; 16], part);
    let path = recording
        .path()
        .join("trial-events")
        .join(format!("{}.{tick}.{count}", name.as_str()));
    assert_eq!(
        std::fs::read_dir(&path).unwrap().count(),
        count.div_ceil(BLOCK_EVENTS)
    );
    let mut seen = 0;
    let mut reader = OpenFileReader::new();
    let mut decoded = DecodedFile::new();
    for index in 0..count.div_ceil(BLOCK_EVENTS) {
        let file = File::open(path.join(index.to_string())).unwrap();
        let recovered = reader.read(&file, &mut decoded);
        assert!(recovered.header);
        assert!(!recovered.stopped_early);
        assert_eq!(decoded.tables.part, part);
        assert_eq!(decoded.tables.ticks[0].tick, tick);
        for event in &decoded.events {
            seen += 1;
            let process = decoded.tables.processes[crate::usize_from_u32(event.process)];
            assert_eq!(process.identity.pid, i32::try_from(seen).unwrap());
            assert_eq!(event.number, crate::u64_from_usize(before + seen));
        }
    }
    assert_eq!(seen, count);
}

#[test]
fn a_gap_stops_the_writer_without_publishing_a_prefix() {
    // Force overflow before starting the reader and check its final error.
    let recording = trial("lost");
    let (mut capture, blocks) = stream::channel(1).unwrap();
    for _ in 0..=BLOCK_EVENTS {
        send_exec(&mut capture, 1);
    }
    let mut writer = start(&recording, blocks);
    assert!(submit(&mut writer, &mut capture, 1, 0).is_err());
    assert_eq!(
        writer.finish().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        std::fs::read_dir(recording.path().join("trial-events"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn the_last_sweep_leaves_room_for_the_sample_part_before_appending() {
    // At 34 ordinary parts and 4,060 pages, even a rollover still fits one page.
    let recording = trial("limit");
    let (_capture, blocks) = stream::channel(1).unwrap();
    let mut writer = start(&recording, blocks);
    writer.pages = 4060;
    let interval = Interval {
        through: 1,
        ..Interval::default()
    };
    writer.reserve(&interval, Some(33)).unwrap();
    let error = writer.reserve(&interval, Some(34)).unwrap_err();
    assert!(error.to_string().contains("part limit"));
    assert_eq!(writer.pages, 4061);
    writer.finish().unwrap();
}

#[test]
fn a_skipped_deadline_links_to_the_previous_completed_sweep() {
    // Skip one scheduled time without losing a group or breaking event numbering.
    let recording = trial("gap");
    let (mut capture, blocks) = stream::channel(1).unwrap();
    let mut writer = start(&recording, blocks);
    submit(&mut writer, &mut capture, 1, 0).unwrap();
    send_exec(&mut capture, 1);
    submit(&mut writer, &mut capture, 3, 0).unwrap();
    writer.finish().unwrap();

    let name = open_name(0, [3; 16], 0);
    let path = recording
        .path()
        .join("trial-events")
        .join(format!("{}.1+3.1/0", name.as_str()));
    assert!(path.is_file());
}

#[test]
fn only_an_empty_buffer_from_an_interrupted_start_is_reused() {
    // Simulate interruption just before unlink. An unexpected file stays untouched.
    let recording = trial("restart");
    let path = recording.path().join("event-buffer");
    std::fs::write(&path, []).unwrap();
    let directory = recording.trial_directory();
    drop(pending::temporary(directory).unwrap());
    assert!(!path.exists());
    std::fs::write(&path, b"other").unwrap();
    assert!(pending::temporary(directory).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"other");
}

#[test]
fn an_exec_pins_its_name_after_the_block_goes_back_to_capture() {
    // The tracker can release this name once acknowledged. The writer must
    // then keep it until a later sweep has retired the process.
    use crate::identity::ProcessIdentity;
    use crate::tracker::EventCreation;

    let recording = trial("named");
    let (mut capture, blocks) = stream::channel(1).unwrap();
    let timebase = crate::clock::Timebase::read().unwrap();
    let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
    collector
        .read_last(&mut crate::cost::Meter::default())
        .unwrap();
    let pid = crate::processes::own_pid().unwrap();
    let identity = collector
        .identities
        .observations()
        .iter()
        .find(|row| row.pid == pid)
        .unwrap()
        .identity;
    let ProcessIdentity::Measured { program, .. } = identity else {
        panic!("own program unavailable");
    };
    let number = program.number();
    let name = collector
        .programs()
        .unwrap()
        .with_program(number, |p| p.executable_name.to_vec());
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        facts: &facts[..length],
        retention_offset_ns: 0,
    };
    let mut writer = Writer::start(&recording, &start, &collector, blocks).unwrap();
    let mut exec = EventObservation::from(Event::Exec { pid });
    exec.identity.creation = EventCreation::Program(identity, None);
    capture.observe(&exec).unwrap();
    let mut sample = Second::new();
    let fill = SecondFill::new(&collector, pid);
    for tick in 1..=2 {
        // The first reclaim clears the dictionary's own recent-use flag.
        // On the next rollover only the writer's earlier exec still names it.
        sample.tick.tick = tick;
        let part = u32::try_from(tick - 1).unwrap();
        let position = position(tick, part);
        let prepared = Prepared {
            sweep: writer.acquire().unwrap(),
            interval: capture.cut().unwrap(),
        };
        if tick == 1 {
            wait_for_return(&capture);
            assert!(capture.unread_programs().eq([number]));
        }
        writer
            .submit(prepared, &mut collector, position, &sample, &fill, true)
            .unwrap();
        wait_for_tick(&writer, tick).unwrap();
        assert!(capture.unread_programs().next().is_none());
        let index = crate::usize_from_u32(number);
        assert_eq!(writer.names.lock().unwrap().held[index], tick == 1);
    }
    collector
        .programs()
        .unwrap()
        .with_program(number, |p| assert_eq!(p.executable_name, name));
    writer.finish().unwrap();
}

#[test]
fn acquisition_can_submit_the_next_sweep_while_publication_is_still_in_flight() {
    // Hold the final name handoff. No sweep can return until we release it.
    // The second submission must fit and the third must immediately refuse.
    let recording = trial("slow");
    let (mut capture, blocks) = stream::channel(2).unwrap();
    let writer = start(&recording, blocks);
    let held = writer.names.lock().unwrap();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        for tick in 1..=2 {
            send_exec(&mut capture, 1);
            queue(&writer, &mut capture, tick, 0).unwrap();
        }
        assert!(
            matches!(writer.acquire(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
    });
    drop(held);
    writer.finish().unwrap();

    assert_eq!(calls, 0);
    check(&recording, 1, 0, 1, 0);
    check(&recording, 2, 0, 1, 1);
}

#[test]
fn the_next_burst_reuses_the_whole_pool_during_the_previous_name_handoff() {
    // Hold the writer after its rename. Require two full turns of the pool before
    // allowing it to acknowledge the first tick, then read both parts from disk.
    let recording = trial("overlap");
    let (mut capture, blocks) = stream::channel(8).unwrap();
    let writer = start(&recording, blocks);
    let held = writer.names.lock().unwrap();
    queue(&writer, &mut capture, 1, 0).unwrap();
    let name = open_name(0, [3; 16], 0);
    let first = recording
        .path()
        .join("trial-events")
        .join(format!("{}.1.0", name.as_str()));
    for _ in 0..5000 {
        if first.is_dir() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(first.is_dir());

    let pool = 8 * BLOCK_EVENTS;
    let total = 2 * pool + 1;
    for number in 1..=total {
        send_exec(&mut capture, number);
        if number % pool == 0 {
            wait_for_return(&capture);
        }
    }
    queue(&writer, &mut capture, 2, 1).unwrap();
    drop(held);
    writer.finish().unwrap();

    check(&recording, 1, 0, 0, 0);
    check(&recording, 2, 1, total, 0);
}

#[test]
fn a_missing_cut_block_refuses_publication_and_releases_the_recording() {
    // Give the writer a sweep after a different reader took its only block.
    // Keep capture open through shutdown so EOF cannot rescue a stranded wait.
    let recording = trial("missing");
    let (mut capture, mut blocks) = stream::channel(1).unwrap();
    send_exec(&mut capture, 1);
    let interval = capture.cut().unwrap();
    blocks.try_read(|_, _| ()).unwrap().unwrap();
    let writer = start(&recording, blocks);
    let mut sweep = writer.acquire().unwrap();
    let mut sample = Second::new();
    sample.tick.tick = 1;
    sweep.boundary = Some(Boundary {
        position: position(1, 0),
        interval,
        tick: sample.tick,
    });

    writer.send(sweep).unwrap();
    let error = writer.finish().unwrap_err();
    drop(capture);

    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    let (_, fresh) = stream::channel(1).unwrap();
    start(&recording, fresh).finish().unwrap();
}
