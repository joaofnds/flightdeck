use super::*;
use crate::files::Room;
use crate::tracker::{Event, EventObservation, stream};
use recording_files::facts::{Facts, facts_encode};
use recording_files::names::open_name;
use recording_files::open_file::{DecodedFile, OpenFileReader};
use std::fs::File;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

mod full_disk;
mod recorder;
mod recording_pipeline;
mod spread;

#[test]
fn an_event_page_reserves_no_process_rows() {
    assert_eq!(event_page().processes.capacity(), 0);
}

#[test]
fn a_whole_burst_awaits_the_writer_and_reaches_disk_in_order() {
    // Withhold the reader until the entire burst is queued. Reuse PIDs
    // and check the number and PID of every event in every published page.
    let recording = trial("stalled");
    let (mut capture, blocks) = stream::journal();
    let total = 300_000;

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for number in 1..=total {
            send_exec(&mut capture, exec_pid(number));
        }
    });
    let mut writer = start(&recording, blocks);
    submit(&mut writer, &mut capture, 1, 0).unwrap();
    writer.finish().unwrap();

    assert_eq!(calls, 0);
    check(&recording, 1, 0, total, 0);
}

fn exec_pid(number: usize) -> usize {
    let limit = usize::try_from(crate::processes::PID_MAX).unwrap();
    (number - 1) % limit + 1
}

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
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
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
        thread::sleep(Duration::from_millis(1));
    }
    panic!("writer did not recycle the full block");
}

fn start(recording: &Arc<Recording>, blocks: Blocks) -> Writer {
    start_with(
        recording,
        blocks,
        |_: u32| -> model::programs::Program<'static> { panic!("unexpected name") },
    )
}

fn start_with(
    recording: &Arc<Recording>,
    blocks: Blocks,
    programs: impl Programs + Send + 'static,
) -> Writer {
    let mut facts = [0; 64];
    let start = appender_start(&mut facts);
    Writer::spawn(recording, &start, 12_000, programs, blocks, None).unwrap()
}

fn appender_start(facts: &mut [u8]) -> AppenderStart<'_> {
    let length = facts_encode(&Facts::default(), facts).unwrap();
    AppenderStart {
        facts: &facts[..length],
        retention_offset_ns: 0,
    }
}

fn position(tick: u64, part: u32) -> AppendPosition {
    AppendPosition {
        run: [3; 16],
        part: Some(part),
        boot: 1,
        tick,
    }
}

fn queue(
    writer: &mut Writer,
    capture: &mut stream::Capture,
    tick: u64,
    part: u32,
) -> io::Result<()> {
    queue_listing(writer, capture, tick, part, &[], &[])
}

fn queue_listing(
    writer: &mut Writer,
    capture: &mut stream::Capture,
    tick: u64,
    part: u32,
    listing: &[i32],
    identities: &[crate::identity::IdentityObservation],
) -> io::Result<()> {
    let interval = capture.cut()?;
    let mut sweep = writer
        .pool
        .capture(&[], identities, listing, &[], &interval)?;
    sweep.boundary = Some(boundary(position(tick, part), interval, None));
    writer.send(sweep)
}

fn boundary(position: AppendPosition, interval: Interval, sample: Option<File>) -> Boundary {
    let now = position.tick * 1_000_000_000;
    Boundary {
        sample,
        position,
        interval,
        tick: Tick {
            tick: position.tick,
            wall_ns: now,
            continuous_ns: now,
            awake_ns: now,
            elapsed_ns: None,
            sources: 0,
        },
    }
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
        thread::sleep(Duration::from_millis(1));
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn check(recording: &Recording, tick: u64, part: u32, count: usize, before: usize) {
    let name = open_name(0, [3; 16], part);
    let path = recording
        .path()
        .join("trial-events")
        .join(format!("{}.{tick}.{count}", name.as_str()));
    check_pages(&path, tick, part, count, before);
}

fn check_pages(path: &Path, tick: u64, part: u32, count: usize, before: usize) {
    assert_eq!(
        std::fs::read_dir(path).unwrap().count(),
        count.div_ceil(BLOCK_EVENTS)
    );
    let mut seen = 0;
    let mut reader = OpenFileReader::new();
    let mut decoded = DecodedFile::new();
    for index in 0..count.div_ceil(BLOCK_EVENTS) {
        let file = File::open(path.join(index.to_string())).unwrap();
        let recovered = reader.read_journal(&file, &mut decoded);
        assert!(recovered.header);
        assert_eq!(recovered.unreadable, None);
        assert!(!recovered.stopped_early);
        assert_eq!(decoded.tables.part, part);
        assert_eq!(decoded.tables.ticks[0].tick, tick);
        for event in &decoded.events {
            seen += 1;
            assert_eq!(event.kind, recording_files::second::EventKind::Exec.code());
            let process = decoded.tables.processes[crate::usize_from_u32(event.process)];
            assert_eq!(process.identity.pid, i32::try_from(exec_pid(seen)).unwrap());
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
    writer.trial_pages = Some(4060);
    let interval = Interval {
        through: 1,
        ..Interval::default()
    };
    writer.reserve(&interval, Some(33)).unwrap();
    let error = writer.reserve(&interval, Some(34)).unwrap_err();
    assert!(error.to_string().contains("part limit"));
    assert_eq!(writer.trial_pages, Some(4061));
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
    let start = appender_start(&mut facts);
    let mut writer = Writer::start(&recording, &start, &collector, blocks, None).unwrap();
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
        let interval = capture.cut().unwrap();
        let prepared = Prepared {
            sample: None,
            sweep: writer.pool.capture(&[], &[], &[], &[], &interval).unwrap(),
            interval,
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
fn recording_continues_across_a_stalled_publication() {
    // Hold the first name handoff through eight cuts and a rollover, then
    // verify every event and its sample part in the published journal.
    let recording = trial("slow");
    let (mut capture, blocks) = stream::channel(8).unwrap();
    let mut writer = start(&recording, blocks);
    let names = Arc::clone(&writer.names);
    let held = names.lock().unwrap();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for tick in 1..=8 {
            send_exec(&mut capture, 1);
            queue(&mut writer, &mut capture, tick, u32::from(tick > 4)).unwrap();
        }
    });
    drop(held);
    // Finishing allows the writer three seconds, which eight publications can pass on a busy Mac.
    wait_for_tick(&writer, 8).unwrap();
    writer.finish().unwrap();

    assert_eq!(calls, 0);
    for tick in 1..=8 {
        check(
            &recording,
            tick,
            u32::from(tick > 4),
            1,
            usize::try_from(tick - 1).unwrap(),
        );
    }
}

#[test]
fn the_next_burst_reuses_the_whole_pool_during_the_previous_name_handoff() {
    // Hold the writer after its rename. Require two full turns of the pool before
    // allowing it to acknowledge the first tick, then read both parts from disk.
    let recording = trial("overlap");
    let (mut capture, blocks) = stream::channel(8).unwrap();
    let mut writer = start(&recording, blocks);
    let names = Arc::clone(&writer.names);
    let held = names.lock().unwrap();
    queue(&mut writer, &mut capture, 1, 0).unwrap();
    let name = open_name(0, [3; 16], 0);
    let first = recording
        .path()
        .join("trial-events")
        .join(format!("{}.1.0", name.as_str()));
    for _ in 0..5000 {
        if first.is_dir() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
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
    queue(&mut writer, &mut capture, 2, 1).unwrap();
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
    let mut writer = start(&recording, blocks);
    let mut sweep = writer.pool.capture(&[], &[], &[], &[], &interval).unwrap();
    let mut sample = Second::new();
    sample.tick.tick = 1;
    sweep.boundary = Some(Boundary {
        sample: None,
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

#[test]
fn the_writer_returns_all_snapshot_room_before_encoding_the_first_page() {
    // Pause on the first program lookup. The full listings of the ticks that
    // wait for a burst and two more must fit, and a further reservation must
    // fail. Only the matching snapshot knows which program each exit of the
    // reused PID belongs to.
    let recording = trial("encoding");
    let ticks = 1 + sweeps::SWEEPS;
    let (mut capture, blocks) = stream::channel(ticks).unwrap();
    let (entered, waiting) = mpsc::sync_channel(1);
    let (resume, paused) = mpsc::sync_channel(1);
    let first = std::cell::Cell::new(true);
    let mut writer = start_with(&recording, blocks, move |entry: u32| {
        if first.replace(false) {
            entered.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        model::programs::Program {
            executable_name: exit_name(entry),
            app_path: None,
        }
    });
    let listing: Vec<i32> = (1..=12_000).collect();
    let last = u32::try_from(ticks).unwrap();
    queue_exit(&mut writer, &mut capture, 1, 0, &listing);
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for tick in 2..=last {
            queue_exit(&mut writer, &mut capture, tick, 1, &listing);
        }
        let refused = writer
            .pool
            .capture(&[], &[], &[], &[], &Interval::default());
        assert!(matches!(refused, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    });
    resume.send(()).unwrap();
    writer.finish().unwrap();

    assert_eq!(calls, 0);
    for tick in 1..=last {
        let part = u32::from(tick > 1);
        let name = open_name(0, [3; 16], part);
        let path = recording
            .path()
            .join("trial-events")
            .join(format!("{}.{tick}.1/0", name.as_str()));
        let mut decoded = DecodedFile::new();
        let recovered =
            OpenFileReader::new().read_journal(&File::open(path).unwrap(), &mut decoded);
        assert!(recovered.header);
        assert!(!recovered.stopped_early);
        assert_eq!(decoded.events.len(), 1);
        let event = &decoded.events[0];
        assert_eq!(event.number, u64::from(tick));
        let process = &decoded.tables.processes[crate::usize_from_u32(event.process)];
        assert_eq!(process.identity.unique_id, u64::from(tick));
        let program = &decoded.tables.programs[crate::usize_from_u32(process.program.unwrap())];
        assert_eq!(
            DecodedFile::text(&decoded.tables.program_text, &program.executable_name),
            exit_name(tick)
        );
    }
}

/// The name of the program that exits at tick `tick`, another for each.
fn exit_name(tick: u32) -> &'static [u8] {
    let tick = crate::usize_from_u32(tick);
    &b"abcdefgh"[tick - 1..tick]
}

fn queue_exit(
    writer: &mut Writer,
    capture: &mut stream::Capture,
    tick: u32,
    part: u32,
    listing: &[i32],
) {
    use crate::identity::{IdentityObservation, ProcessCreation, ProcessIdentity};
    use crate::tracker::{EventCreation, ExitSource, Noticed};

    let creation = ProcessCreation {
        unique_id: u64::from(tick),
        pid_version: 1,
    };
    let identity = IdentityObservation {
        pid: 1,
        identity: ProcessIdentity::Measured {
            creation,
            program: ProgramReference::entry(tick),
        },
        ..IdentityObservation::EMPTY
    };
    let mut event = EventObservation::from(Event::Exit {
        pid: 1,
        last: Err(crate::processes::Unreadable::Gone),
        noticed: Noticed::OnExit,
    });
    let mut source = ExitSource::unwatched(Ok(creation));
    source.watched_unique_id = Some(creation.unique_id);
    event.identity.creation = EventCreation::Exit(source);
    capture.observe(&event).unwrap();
    queue_listing(writer, capture, u64::from(tick), part, listing, &[identity]).unwrap();
}
