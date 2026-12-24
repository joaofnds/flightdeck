use super::*;
use recording_files::read::incident::Observation;
use std::net::SocketAddr;
use std::path::PathBuf;

struct Expected {
    place: Place,
    path: PathBuf,
    listener: SocketAddr,
    peer: SocketAddr,
}

#[test]
fn three_bursts_keep_one_lifetime_and_distinct_resources_across_rollover() {
    // Change the file and TCP endpoints on the same child each tick. Restart
    // after exit, then check the three holds and the entire lifetime.
    let mut child = Workload::new();
    let (root, stores) = saved::grants("consecutive");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let path = root.join("files");
    let first = Recording::create_trial(&path).unwrap();
    let expected = record(&first, trial, identity, &mut child);
    drop(first);
    let reopened = Recording::open(&path).unwrap();
    let next = Run {
        identity: [8; 16],
        boot: saved::now().boot,
        shared: Shared::new(),
    };
    Sealer::prepare(
        &reopened,
        next,
        InProcessBuild,
        &saved::now(),
        &mut no_steps,
    )
    .unwrap();
    drop(reopened);
    assert_eq!(expected.each_ref().map(|tick| tick.place.part), [0, 0, 1]);
    check_transition(&path, &expected.each_ref().map(|tick| tick.place), identity);
    for tick in &expected {
        let member = find_member(&path, tick.place, identity);
        inspect_history(&root, &child, &member, std::slice::from_ref(tick), true);
    }
    let first = expected[0].place.name();
    let last = expected[2].place.name();
    let found = search(
        &path,
        first.wall_second..last.wall_second + 1,
        None,
        None,
        "controlled",
        || false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(found.members.len(), 1);
    let member = found.members.into_iter().next().unwrap();
    assert_eq!(member.identity, identity);
    assert_eq!(member.boot, expected[0].place.boot);
    inspect_history(&root, &child, &member, &expected, false);
    let exec = group_path(&path, expected[0].place).join("1");
    check_missing(&path, &exec, expected[2].place);
    check_missing(
        &path,
        &group_path(&path, expected[1].place),
        expected[2].place,
    );
}

// An intact final part cannot establish which events came before it.
fn check_missing(path: &Path, item: &Path, last: Place) {
    let removed = path.join("removed");
    std::fs::rename(item, &removed).unwrap();
    let held = last.name();
    let result = search(
        path,
        held.wall_second..held.wall_second + 1,
        Some(held),
        None,
        "controlled",
        || false,
    );
    std::fs::rename(&removed, item).unwrap();
    assert!(matches!(result, Err(recording_files::ReadError::Refused)));
}

fn record(
    recording: &Recording,
    trial: Trial<2>,
    identity: ProcessIdentity,
    child: &mut Workload,
) -> [Expected; 3] {
    let run = Run {
        identity: [3; 16],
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
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &facts[..length],
    };
    let mut appender = Appender::new(recording, run, &start).unwrap();
    let mut pending = PendingScans::new(trial, appender.position(1), 3).unwrap();
    let expected = capture(
        recording,
        &start,
        child,
        identity,
        &mut appender,
        &mut pending,
    );
    appender.end();
    let mut trial = pending.finish();
    for source in [Source::Files, Source::Network] {
        trial.save(&saved::now(), source).unwrap();
    }
    trial.stop(&saved::now()).unwrap();
    expected
}

fn capture(
    recording: &Recording,
    start: &AppenderStart<'_>,
    child: &mut Workload,
    identity: ProcessIdentity,
    appender: &mut Appender,
    pending: &mut PendingScans<2>,
) -> [Expected; 3] {
    let mut replay = Replay::new(3);
    let mut previous = None;
    let mut samples = Vec::with_capacity(3);
    // Simulate :58, :59, :00 without waiting for a minute boundary. The
    // descriptor scan and its verification interval use the real clocks.
    let wall = (saved::now().wall_ns / (60 * SECOND_NS) * 60 - 2) * SECOND_NS;
    let expected = std::array::from_fn(|index| {
        change_resources(child, index);
        let tick = u64::try_from(index).unwrap() + 1;
        let mut position = None;
        let mut sample = Second::new();
        sample.tick.tick = tick;
        let times = crate::recording::observation_times(Timebase::read().unwrap()).unwrap();
        sample.tick.wall_ns = wall + (tick - 1) * SECOND_NS;
        sample.tick.awake_ns = times.awake_ns;
        sample.tick.continuous_ns = times.continuous_ns;
        sample.tick.elapsed_ns = previous
            .replace(times.continuous_ns)
            .map(|p| times.continuous_ns - p);
        let usage = crate::processes::read_usage(Timebase::read().unwrap(), identity.pid)
            .unwrap()
            .unwrap();
        let mut journal = Journal::new(recording);
        replay.sweep(
            &mut sample,
            identity,
            usage,
            |second| {
                pending.observe(second).unwrap();
                if tick == 3 {
                    child.finish();
                }
            },
            |sample, page| {
                // Use the ordinary append to assign the part before the child exits.
                let written = position.get_or_insert_with(|| {
                    assert_eq!(appender.append(sample, program), Outcome::Written);
                    appender.position(tick)
                });
                journal.append(*written, start, page);
            },
        );
        let position = position.unwrap();
        journal.publish(position, &sample);
        let place = place_of(position, &sample).unwrap();
        samples.push((position, sample));
        Expected {
            place,
            path: child.path().to_owned(),
            listener: child.listener(),
            peer: child.peer(),
        }
    });
    // Withhold all private acknowledgments until the child is gone.
    for (position, sample) in samples {
        pending.confirm(position, &sample).unwrap();
    }
    expected
}

fn change_resources(child: &mut Workload, index: usize) {
    if index > 0 {
        let old = child.listener();
        if index == 1 {
            child.rename();
        } else {
            child.replace();
        }
        child.relisten();
        assert_ne!(child.listener(), old);
    }
}

fn inspect_history(
    root: &Path,
    child: &Workload,
    member: &recording_files::read::incident::search::Member,
    ticks: &[Expected],
    held: bool,
) {
    let path = root.join("files");
    let first = ticks.first().unwrap().place.name();
    let last = ticks.last().unwrap().place.name();
    let selection = Selection {
        kind: member.group.kind,
        app: &member.group.app,
        executable: &member.group.executable,
        seconds: first.wall_second..last.wall_second + 1,
        held: held.then_some(first),
    };
    let mut incident =
        Incident::for_process(&path, selection, member.boot, &member.identity).unwrap();
    let mut samples = 0;
    let mut exits = 0;
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        for row in page.rows {
            assert_eq!(row.identity, member.identity);
            match row.record {
                Record::Sample { invalid_cpu, .. } => {
                    assert_eq!(row.place, ticks[samples].place);
                    if row.place.tick > 1 {
                        assert_eq!(invalid_cpu, [false; 2], "held={held} place={:?}", row.place);
                    }
                    check_resources(root, child, &row, &ticks[samples]);
                    samples += 1;
                }
                Record::Exit { number, .. } => {
                    assert_eq!(row.place.name(), last);
                    assert_eq!(number, u64::try_from(TOTAL * 3).unwrap());
                    exits += 1;
                }
            }
        }
        let Some(next) = page.continuation else {
            assert_eq!(samples, ticks.len());
            assert_eq!(exits, usize::from(last.tick == 3));
            assert!(!page.lifetime.unwrap().conflict);
            return;
        };
        incident = next;
    }
    panic!("incident did not finish");
}

fn check_resources(root: &Path, child: &Workload, row: &Observation, tick: &Expected) {
    let [mut files, mut network] = saved::reopen(root);
    check_file_rows(child, &tick.path, |take| {
        files
            .lookup_interval(
                &saved::now(),
                row.place,
                row.identity,
                row.continuous_ns,
                take,
            )
            .unwrap()
    });
    check_endpoints(tick.listener, tick.peer, None, |take| {
        network
            .lookup_interval(
                &saved::now(),
                row.place,
                row.identity,
                row.continuous_ns,
                take,
            )
            .unwrap()
    });
}
