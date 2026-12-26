use super::*;
use recording_files::apps::KeyKind;
use recording_files::lifecycle::{InProcessBuild, Sealer, no_steps};
use recording_files::read::Place;
use recording_files::read::incident::{Incident, Record, Selection};
use recording_files::retention::ClockReading;
use recording_files::second::ProcessIdentity;

pub(super) fn check(
    root: &Path,
    work: Workload,
    positions: &[AppendPosition],
    descriptors: Descriptors,
    journal: bool,
    omitted: u64,
) -> u64 {
    let path = root.join("files");
    let recording = Recording::open(&path).unwrap();
    assert!(positions.iter().map(|position| position.tick).eq(1..=TICKS));
    let groups = path.join("trial-events");
    assert_eq!(groups.try_exists().unwrap(), journal);
    if journal {
        assert_eq!(std::fs::read_dir(&groups).unwrap().count(), positions.len());
    }
    let mut reader = OpenFileReader::new();
    let mut samples = DecodedFile::new();
    let mut page = DecodedFile::new();
    let mut inline = 0;
    let mut generated = 0;
    for part in positions.chunk_by(|a, b| a.part == b.part) {
        let first = part[0];
        let name = open_name(first.tick / 60, first.run, first.part.unwrap());
        let file = File::open(recording.path().join("open").join(name.as_str())).unwrap();
        let recovered = reader.read(&file, &mut samples);
        assert!(recovered.header);
        assert!(!recovered.stopped_early);
        assert_eq!(recovered.whole_length, file.metadata().unwrap().len());
        assert_eq!(samples.seconds.len(), part.len());
        for (index, &position) in part.iter().enumerate() {
            check_rows(work, &samples, index, position, generated);
            let count = work.events(position.tick);
            let prefix = count.min(EVENTS_PER_TICK_MAX);
            let range = samples.seconds[index].events.clone();
            assert_eq!(range.len(), if journal { 0 } else { prefix });
            if journal {
                let directory = groups.join(format!("{}.{}.{count}", name.as_str(), position.tick));
                check_group(
                    &mut reader,
                    &mut page,
                    &directory,
                    position,
                    count,
                    generated,
                );
            } else {
                check_events(&samples, range, generated, inline);
            }
            inline += crate::u64_from_usize(prefix);
            generated += crate::u64_from_usize(count);
        }
    }
    assert_eq!(generated - inline, omitted);
    check_holds(&recording, work, positions, descriptors);
    generated
}

fn check_rows(
    work: Workload,
    samples: &DecodedFile,
    index: usize,
    position: AppendPosition,
    generated: u64,
) {
    let tables = &samples.tables;
    let tick = tables.ticks[index];
    assert_eq!(tables.run, position.run);
    assert_eq!(tables.boot, position.boot);
    assert_eq!(Some(tables.part), position.part);
    assert_eq!(tick.tick, position.tick);
    assert_eq!(tick.wall_ns, tick.tick * SECOND_NS);
    assert_eq!(tick.continuous_ns, tick.wall_ns);
    let rows = samples.seconds[index].processes.clone();
    let prefix = work.events(tick.tick).min(EVENTS_PER_TICK_MAX);
    let exits = (prefix + usize::try_from(generated % 3).unwrap()) / 3;
    assert_eq!(rows.len(), work.live() + exits);
    let first_exit = generated + (2 - generated % 3);
    for (offset, row) in rows.enumerate() {
        let process = samples.process_rows[crate::usize_from_u32(row)].process;
        let identity = tables.processes[crate::usize_from_u32(process)].identity;
        let expected = if offset < work.live() {
            work.live_identity(tick.tick, offset)
        } else {
            input::event_identity(first_exit + 3 * crate::u64_from_usize(offset - work.live()))
        };
        assert_eq!(identity, expected);
    }
}

// Seal on restart, then inspect the same PID on both sides of the minute boundary.
fn check_holds(
    recording: &Recording,
    work: Workload,
    positions: &[AppendPosition],
    descriptors: Descriptors,
) {
    let now = ClockReading {
        boot: 1,
        wall_ns: 64 * SECOND_NS,
        continuous_ns: 64 * SECOND_NS,
    };
    let next = Run {
        identity: [8; 16],
        boot: 1,
        shared: Shared::new(),
    };
    let sealer = Sealer::prepare(recording, next, InProcessBuild, &now, &mut no_steps).unwrap();
    assert_eq!(sealer.seals_dropped(), 0);
    drop(sealer);
    let slot = (0..work.live())
        .find(|&index| {
            work.live_identity(59, index).unique_id != work.live_identity(60, index).unique_id
        })
        .unwrap();
    assert_ne!(positions[58].part, positions[59].part);
    assert_eq!(
        work.live_identity(59, slot).pid,
        work.live_identity(60, slot).pid
    );
    for &position in &positions[58..60] {
        let place = Place {
            boot: position.boot,
            run: position.run,
            part: position.part.unwrap(),
            tick: position.tick,
            wall_ns: position.tick * SECOND_NS,
        };
        check_sample(
            recording.path(),
            place,
            work.live_identity(place.tick, slot),
            descriptors,
        );
    }
}

fn check_sample(path: &Path, place: Place, identity: ProcessIdentity, descriptors: Descriptors) {
    let selection = Selection {
        kind: KeyKind::Executable,
        app: b"fixture",
        executable: b"fixture",
        seconds: place.tick..place.tick + 1,
        held: Some(place.name()),
    };
    let mut incident = Incident::for_process(path, selection, place.boot, &identity).unwrap();
    let history = incident.descriptor_history().unwrap();
    let mut seen = 0;
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        for row in page.rows {
            assert_eq!(row.place, place);
            assert_eq!(row.identity, identity);
            assert!(matches!(row.record, Record::Sample { .. }));
            assert_eq!(row.continuous_ns, place.wall_ns);
            seen += 1;
        }
        let Some(next) = page.continuation else {
            assert_eq!(seen, 1);
            histories::check(&history, place, identity, descriptors == Descriptors::Save);
            return;
        };
        incident = next;
    }
    panic!("process inspection exceeded its page bound");
}

fn check_group(
    reader: &mut OpenFileReader,
    page: &mut DecodedFile,
    path: &Path,
    position: AppendPosition,
    count: usize,
    before: u64,
) {
    let pages = count.div_ceil(BLOCK_EVENTS);
    assert_eq!(std::fs::read_dir(path).unwrap().count(), pages);
    let mut seen = 0;
    for index in 0..pages {
        let file = File::open(path.join(index.to_string())).unwrap();
        let recovered = reader.read_journal(&file, page);
        assert!(recovered.header);
        assert!(!recovered.stopped_early);
        assert_eq!(recovered.whole_length, file.metadata().unwrap().len());
        assert_eq!(page.tables.run, position.run);
        assert_eq!(page.tables.boot, position.boot);
        assert_eq!(Some(page.tables.part), position.part);
        assert_eq!(page.seconds.len(), 1);
        assert!(page.process_rows.is_empty());
        assert!(page.coalition_rows.is_empty());
        assert!(page.machine.is_empty());
        assert_eq!(page.tables.ticks[0].tick, position.tick);
        assert_eq!(page.tables.ticks[0].wall_ns, position.tick * SECOND_NS);
        assert_eq!(page.events.len(), BLOCK_EVENTS.min(count - seen));
        let start = before + crate::u64_from_usize(seen);
        check_events(
            page,
            0..u32::try_from(page.events.len()).unwrap(),
            start,
            start,
        );
        seen += page.events.len();
    }
    assert_eq!(seen, count);
}

fn check_events(file: &DecodedFile, range: std::ops::Range<u32>, generated: u64, before: u64) {
    for (offset, index) in (0_u64..).zip(range) {
        let event = &file.events[crate::usize_from_u32(index)];
        let identity = file.tables.processes[crate::usize_from_u32(event.process)].identity;
        assert_eq!(event.number, before + offset + 1);
        assert_eq!(u64::from(event.kind), (generated + offset) % 3 + 1);
        assert_eq!(identity, input::event_identity(generated + offset));
    }
}
