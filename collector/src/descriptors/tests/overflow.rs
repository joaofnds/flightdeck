use super::*;
use crate::files::tests::overflow::{IMAGE, Replay, TOTAL};
use crate::tracker::tests::replay::BLOCK;
use model::programs::Program;
use recording_files::directory::Directory;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::{
    Appender, AppenderStart, InProcessBuild, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::names::{Name, open_name};
use recording_files::open_file::{Appended, OpenFileWriter, OpenHeader};
use recording_files::read::incident::{Incident, Record, Selection, search::search};
use std::path::Path;

mod consecutive;
mod crash;

#[test]
fn an_overflowing_exit_survives_restart_with_only_its_observed_resources() {
    // Split start and exec at the first page boundary. Delay the ordinary append
    // until the child exits, seal on restart, then inspect the original held tick.
    let mut child = Workload::new();
    let (root, stores) = saved::grants("overflow");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let path = root.join("files");
    let first = Recording::create_trial(&path).unwrap();
    let place = record_burst(&first, [3; 16], identity, Some(trial), &mut child);
    drop(first);
    let mut next = Workload::new();
    let other = target(Timebase::read().unwrap(), next.child()).unwrap();
    let second = Recording::open(&path).unwrap();
    let later = record_burst(&second, [8; 16], other, None, &mut next);
    drop(second);
    assert_ne!(other.unique_id, identity.unique_id);
    assert_eq!(place.tick, later.tick);
    assert_eq!(place.part, later.part);
    inspect(&root, Some(&child), place, identity);
    inspect(&root, None, later, other);
    check_transition(&path, &[place], identity);
    check_damage(&path, place);
}

fn program(number: u32) -> Program<'static> {
    Program {
        executable_name: match number {
            1 => b"launcher",
            IMAGE => b"controlled",
            _ => panic!("unexpected program {number}"),
        },
        app_path: None,
    }
}

fn record_burst(
    recording: &Recording,
    id: [u8; 16],
    identity: ProcessIdentity,
    trial: Option<Trial<2>>,
    child: &mut Workload,
) -> Place {
    let path = recording.path();
    let run = Run {
        identity: id,
        boot: saved::now().boot,
        shared: Shared::new(),
    };
    let sealer = Sealer::prepare(
        recording,
        run.clone(),
        InProcessBuild,
        &saved::now(),
        &mut no_steps,
    )
    .unwrap();
    let usage = crate::processes::read_usage(Timebase::read().unwrap(), identity.pid)
        .unwrap()
        .unwrap();
    let (mut position, mut sample) = sample_enrolled(&[Ok(identity)], 1);
    position.run = run.identity;
    let mut early = trial.map(|trial| PendingScans::new(trial, position, 1).unwrap());
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &facts[..length],
    };
    let mut appender = Appender::new(recording, run, &start).unwrap();
    let mut journal = Journal::new(recording);
    Replay::new(1).sweep(
        &mut sample,
        identity,
        usage,
        |second| {
            if let Some(scans) = &mut early {
                scans.observe(second).unwrap();
            }
            child.finish();
        },
        |_, page| journal.append(position, &start, page),
    );
    journal.publish(position, &sample);
    // The published journal must already be searchable without an ordinary sample.
    find_member(path, place_of(position, &sample).unwrap(), identity);
    assert_eq!(appender.append(&sample, program), Outcome::Written);
    let written = appender.position(sample.tick.tick);
    assert_eq!(written, position);
    appender.end();
    if let Some(mut scans) = early {
        scans.confirm(written, &sample).unwrap();
        let mut confirmed = scans.finish();
        for source in [Source::Files, Source::Network] {
            confirmed.save(&saved::now(), source).unwrap();
        }
        confirmed.stop(&saved::now()).unwrap();
    }
    place_of(written, &sample).unwrap()
}

fn find_member(
    path: &Path,
    place: Place,
    identity: ProcessIdentity,
) -> recording_files::read::incident::search::Member {
    let held = place.name();
    let found = search(
        path,
        held.wall_second..held.wall_second + 1,
        Some(held),
        None,
        "controlled",
        || false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(found.members.len(), 1);
    let member = found.members.into_iter().next().unwrap();
    assert_eq!(member.boot, place.boot);
    assert_eq!(member.identity, identity);
    member
}

fn inspect(root: &Path, observed: Option<&Workload>, place: Place, identity: ProcessIdentity) {
    let path = root.join("files");
    let held = place.name();
    let seconds = held.wall_second..held.wall_second + 1;
    let member = find_member(&path, place, identity);
    let selection = Selection {
        kind: member.group.kind,
        app: &member.group.app,
        executable: &member.group.executable,
        seconds,
        held: Some(held),
    };
    let mut incident =
        Incident::for_process(&path, selection, member.boot, &member.identity).unwrap();
    let mut samples = 0;
    let mut exits = 0;
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        for row in page.rows {
            assert_eq!(row.place, place);
            assert_eq!(row.identity, identity);
            match row.record {
                Record::Sample { .. } => {
                    samples += 1;
                    if let Some(child) = observed {
                        saved::check_held(root, child, &row);
                    } else {
                        for mut store in saved::reopen(root) {
                            let lookup = store.lookup_interval(
                                &saved::now(),
                                row.place,
                                row.identity,
                                row.continuous_ns,
                                |_, _| panic!("borrowed a descriptor"),
                            );
                            assert_eq!(lookup, Err(Error::Missing));
                        }
                    }
                }
                Record::Exit { number, .. } => {
                    assert_eq!(number, u64::try_from(TOTAL).unwrap());
                    exits += 1;
                }
            }
        }
        let Some(next) = page.continuation else {
            assert_eq!(samples, 1);
            assert_eq!(exits, 1);
            return;
        };
        incident = next;
    }
    panic!("incident did not finish");
}

struct Journal {
    root: Directory,
    pages: Directory,
    writer: OpenFileWriter,
    count: u32,
    bytes: u64,
}

impl Journal {
    fn new(recording: &Recording) -> Self {
        let directory = Directory::open(recording.path()).unwrap();
        let name = Name::text("trial-events");
        if let Err(error) = directory.make_directory(&name) {
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        }
        let root = directory.open_real_directory(&name).unwrap();
        let pending = Name::text("pending");
        if let Err(error) = root.make_directory(&pending) {
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            Self::discard_unpublished(&root, &pending).unwrap();
            root.make_directory(&pending).unwrap();
        }
        let pages = root.open_real_directory(&pending).unwrap();
        Self {
            root,
            pages,
            writer: OpenFileWriter::new(),
            count: 0,
            bytes: 0,
        }
    }

    // The recording lock excludes the old writer. Only the rename commits a
    // sweep, even if the last page reached disk. Cleanup can itself be interrupted.
    fn discard_unpublished(root: &Directory, pending: &Name) -> io::Result<()> {
        let pages = root.open_real_directory(pending)?;
        for index in 0..TOTAL.div_ceil(BLOCK) {
            let name = Name::decimal(u64::try_from(index).unwrap());
            match pages.open_regular(&name) {
                Ok(_) => pages.remove(&name)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        root.remove_directory(pending)
    }

    fn append(&mut self, position: AppendPosition, start: &AppenderStart<'_>, page: &Second) {
        let minute = page.tick.wall_ns / 60_000_000_000;
        let name = Name::decimal(u64::from(self.count));
        let mut file = self.pages.create_file(&name).unwrap();
        let header = OpenHeader {
            run: position.run,
            part: position.part.unwrap(),
            wall_minute: minute,
            boot: position.boot,
            retention_offset_ns: start.retention_offset_ns,
            facts: start.facts,
        };
        self.writer.begin(&header, &mut file).unwrap();
        let result = self.writer.append(page, program, &mut file).unwrap();
        assert!(matches!(result, Appended::Written));
        self.count += 1;
        self.bytes += self.writer.whole_length();
    }

    fn publish(self, position: AppendPosition, sample: &Second) {
        assert_eq!(usize::try_from(self.count).unwrap(), TOTAL.div_ceil(BLOCK));
        eprintln!(
            "overflow: events={TOTAL} pages={} bytes={}",
            self.count, self.bytes
        );
        let logical = open_name(
            sample.tick.wall_ns / 60_000_000_000,
            position.run,
            position.part.unwrap(),
        );
        let published = Name::text(&format!("{}.{}.{TOTAL}", logical.as_str(), position.tick));
        self.root
            .rename_exclusive(&Name::text("pending"), &published)
            .unwrap();
    }
}

fn group_path(path: &Path, place: Place) -> std::path::PathBuf {
    let name = open_name(place.name().wall_second / 60, place.run, place.part);
    path.join("trial-events")
        .join(format!("{}.{}.{TOTAL}", name.as_str(), place.tick))
}

// Check the transition itself. The sample alone could supply the exit's program.
fn check_transition(path: &Path, places: &[Place], identity: ProcessIdentity) {
    check_pages(places, identity, TOTAL * places.len(), |place| {
        group_path(path, place)
    });
}

fn check_pages(
    places: &[Place],
    identity: ProcessIdentity,
    exit: usize,
    directory: impl Fn(Place) -> std::path::PathBuf,
) {
    use recording_files::open_file::{DecodedFile, OpenFileReader};
    let mut reader = OpenFileReader::new();
    let mut decoded = DecodedFile::new();
    let mut seen = 0;
    for &place in places {
        let pages = directory(place);
        for index in 0..TOTAL.div_ceil(BLOCK) {
            let file = std::fs::File::open(pages.join(index.to_string())).unwrap();
            let recovered = reader.read(&file, &mut decoded);
            assert!(recovered.header);
            assert!(!recovered.stopped_early);
            assert_eq!(recovered.whole_length, file.metadata().unwrap().len());
            let tables = &decoded.tables;
            assert_eq!(tables.run, place.run);
            assert_eq!(tables.boot, place.boot);
            assert_eq!(tables.part, place.part);
            assert_eq!(tables.ticks[0].tick, place.tick);
            assert_eq!(tables.ticks[0].wall_ns, place.wall_ns);
            for event in &decoded.events {
                seen += 1;
                assert_eq!(event.number, u64::try_from(seen).unwrap());
                let process = tables.processes[usize::try_from(event.process).unwrap()];
                let (kind, version, program_number) = match seen {
                    BLOCK => (1, identity.pid_version - 1, 1),
                    n if n == BLOCK + 1 => (2, identity.pid_version, IMAGE),
                    n if n == exit => (3, identity.pid_version, IMAGE),
                    _ => {
                        let pid = i32::try_from(seen).unwrap();
                        assert_eq!(
                            process.identity.pid,
                            if pid >= identity.pid { pid + 1 } else { pid }
                        );
                        assert_eq!(event.kind, 1);
                        continue;
                    }
                };
                assert_eq!(event.kind, kind);
                assert_eq!(process.identity.pid, identity.pid);
                assert_eq!(process.identity.unique_id, identity.unique_id);
                assert_eq!(process.identity.pid_version, version);
                let name = &tables.programs[usize::try_from(process.program.unwrap()).unwrap()]
                    .executable_name;
                let range =
                    usize::try_from(name.start).unwrap()..usize::try_from(name.end).unwrap();
                assert_eq!(
                    &tables.program_text[range],
                    program(program_number).executable_name
                );
            }
        }
        assert_eq!(seen, TOTAL * usize::try_from(place.tick).unwrap());
    }
}

fn check_damage(path: &Path, place: Place) {
    // Damage must refuse the whole search, even though its sample is intact.
    let held = place.name();
    let minute = held.wall_second / 60;
    let name = open_name(minute, place.run, place.part);
    let group = group_path(path, place);
    let page = |index: usize| group.join(index.to_string());
    let find = || {
        search(
            path,
            held.wall_second..held.wall_second + 1,
            Some(held),
            None,
            "controlled",
            || false,
        )
    };
    let wrong = open_name(minute, place.run, place.part + 1);
    let count = TOTAL.div_ceil(BLOCK);
    for changed in [
        format!("{}.1.{}", name.as_str(), (count - 1) * BLOCK),
        format!("{}.1.{TOTAL}", wrong.as_str()),
        format!("{}.2.{TOTAL}", name.as_str()),
        format!(
            "{}.1.{TOTAL}",
            open_name(minute, [9; 16], place.part).as_str()
        ),
    ] {
        let renamed = group.with_file_name(&changed);
        std::fs::rename(&group, &renamed).unwrap();
        let result = search(
            path,
            held.wall_second..held.wall_second + 1,
            None,
            None,
            "controlled",
            || false,
        );
        let held_result = find();
        std::fs::rename(&renamed, &group).unwrap();
        assert!(result.is_err(), "accepted {changed}");
        assert!(held_result.is_err(), "accepted {changed} on hold");
    }
    let first = page(0);
    let next = page(1);
    let saved = group.join("original");
    std::fs::rename(&first, &saved).unwrap();
    std::fs::rename(&next, &first).unwrap();
    std::fs::rename(&saved, &next).unwrap();
    assert!(matches!(find(), Err(recording_files::ReadError::Refused)));
    std::fs::rename(&next, &saved).unwrap();
    std::fs::rename(&first, &next).unwrap();
    std::fs::rename(&saved, &first).unwrap();
    let middle = page(1);
    let moved = group.join("removed");
    std::fs::rename(&middle, &moved).unwrap();
    assert!(find().is_err());
    std::fs::rename(&moved, &middle).unwrap();
    assert!(find().unwrap().is_some());
    let tail = page(count - 1);
    let file = std::fs::OpenOptions::new().write(true).open(tail).unwrap();
    let length = file.metadata().unwrap().len();
    file.set_len(length - 1).unwrap();
    assert!(matches!(find(), Err(recording_files::ReadError::Refused)));
}
