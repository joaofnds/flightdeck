use super::*;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::Duration;

const CUT: &str = "FLIGHTDECK_TRIAL_CUT";
const WITHIN: Duration = Duration::from_secs(10);
const EXIT: usize = 3 * TOTAL;

#[test]
fn the_published_exit_survives_without_its_sample() {
    // Kill after publication but before appending the rollover sample.
    replay("published", 2, 3);
}

#[test]
fn the_exit_and_sample_survive_together_exactly_once() {
    // Kill after both writes but before an orderly close.
    replay("both", 3, 3);
}

#[test]
fn a_torn_sample_cannot_hide_a_published_exit() {
    // Remove the last byte of the new part after killing the writer.
    replay("torn", 2, 3);
}

#[test]
fn the_sample_survives_without_an_unpublished_exit() {
    // Write the sample with its complete event pages still pending.
    replay("sample", 3, 2);
}

#[test]
fn a_partial_burst_neither_leaks_nor_blocks_the_next_run() {
    // Stop with just the first page of the third burst on disk.
    replay("partial", 2, 2);
}

#[test]
fn a_complete_burst_stays_private_until_renamed() {
    // Stop with every page on disk but no publication or sample.
    replay("unpublished", 2, 2);
}

fn replay(cut: &str, samples: usize, bursts: usize) {
    let root = scratch::directory().join(cut);
    std::fs::create_dir(&root).unwrap();
    let path = root.join("files");
    let (identity, places) = interrupt(&root, cut);
    check_cut(&path, &places, identity, cut);

    restart(&path, [7; 16]);
    check(&path, identity, &places, samples, bursts);
    let mut next = Workload::new();
    let other = target(Timebase::read().unwrap(), next.child()).unwrap();
    let recording = Recording::open(&path).unwrap();
    let later = record_burst(&recording, [8; 16], other, None, &mut next);
    drop(recording);
    restart(&path, [9; 16]);

    check(&path, identity, &places, samples, bursts);
    assert!(!path.join("trial-events/pending").try_exists().unwrap());
    check_transition(&path, &[later], other);
    find_member(&path, later, other);
    eprintln!(
        "crash: {cut} samples={samples} events={} checks=2",
        bursts * TOTAL
    );
}

fn interrupt(root: &Path, cut: &str) -> (ProcessIdentity, [Place; 3]) {
    let (mut control, worker) = UnixStream::pair().unwrap();
    control.set_read_timeout(Some(WITHIN)).unwrap();
    let mut writer = child::spawn_with_streams_only(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "descriptors::tests::overflow::crash::writer",
                "--nocapture",
            ])
            .env(CUT, cut)
            .current_dir(root)
            .stdin(Stdio::from(OwnedFd::from(worker)))
            .stdout(Stdio::null()),
    );
    control.write_all(b"trial").unwrap();
    let mut first = [0; 8];
    control.read_exact(&mut first).unwrap();
    let identity = target(Timebase::read().unwrap(), &mut writer.child).unwrap();
    writer.child.kill().unwrap();
    assert_eq!(writer.wait(WITHIN).signal(), Some(9));
    (identity, places(u64::from_ne_bytes(first)))
}

fn places(first: u64) -> [Place; 3] {
    let boot = saved::now().boot;
    [0, 1, 2].map(|index| Place {
        run: [3; 16],
        boot,
        part: u32::from(index == 2),
        tick: index + 1,
        wall_ns: first + index * SECOND_NS,
    })
}

fn check_cut(path: &Path, places: &[Place; 3], identity: ProcessIdentity, cut: &str) {
    let place = places[2];
    let pending = path.join("trial-events/pending");
    let pages = match cut {
        "partial" => 1,
        "unpublished" | "sample" => TOTAL.div_ceil(BLOCK),
        _ => 0,
    };
    assert_eq!(pending.try_exists().unwrap(), pages != 0);
    for index in 0..TOTAL.div_ceil(BLOCK) {
        assert_eq!(
            pending.join(index.to_string()).try_exists().unwrap(),
            index < pages
        );
    }
    assert_eq!(group_path(path, place).try_exists().unwrap(), pages == 0);
    if pages == TOTAL.div_ceil(BLOCK) {
        check_pages(places, identity, EXIT, |tick| {
            if tick == place {
                pending.clone()
            } else {
                group_path(path, tick)
            }
        });
    }
    let name = open_name(place.name().wall_second / 60, place.run, place.part);
    let sample = path.join("open").join(name.as_str());
    assert_eq!(
        sample.try_exists().unwrap(),
        matches!(cut, "sample" | "both" | "torn")
    );
    if cut == "torn" {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(sample)
            .unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
    }
}

fn restart(path: &Path, identity: [u8; 16]) {
    let recording = Recording::open(path).unwrap();
    let run = Run {
        identity,
        boot: saved::now().boot,
        shared: Shared::new(),
    };
    Sealer::prepare(
        &recording,
        run,
        InProcessBuild,
        &saved::now(),
        &mut no_steps,
    )
    .unwrap();
}

fn check(
    path: &Path,
    identity: ProcessIdentity,
    places: &[Place; 3],
    samples: usize,
    bursts: usize,
) {
    check_pages(&places[..bursts], identity, EXIT, |place| {
        group_path(path, place)
    });
    assert_eq!(
        group_path(path, places[2]).try_exists().unwrap(),
        bursts == 3
    );
    let first = places[0].name();
    let last = places[2].name();
    check_last(path, places[2], identity, samples == 3 || bursts == 3);
    let member = find_member(path, places[0], identity);
    let selection = Selection {
        kind: member.group.kind,
        app: &member.group.app,
        executable: &member.group.executable,
        seconds: first.wall_second..last.wall_second + 1,
        held: None,
    };
    let mut incident = Incident::for_process(path, selection, member.boot, &identity).unwrap();
    let mut seen = 0;
    let mut exits = 0;
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        for row in page.rows {
            assert_eq!(row.identity, identity);
            match row.record {
                Record::Sample { .. } => {
                    assert_eq!(row.place, places[seen]);
                    seen += 1;
                }
                Record::Exit { number, .. } => {
                    assert_eq!(row.place, places[2]);
                    assert_eq!(number, u64::try_from(EXIT).unwrap());
                    exits += 1;
                }
            }
        }
        let Some(next) = page.continuation else {
            assert_eq!(seen, samples);
            assert_eq!(exits, usize::from(bursts == 3));
            assert!(!page.lifetime.unwrap().conflict);
            return;
        };
        incident = next;
    }
    panic!("incident did not finish");
}

fn check_last(path: &Path, place: Place, identity: ProcessIdentity, visible: bool) {
    if visible {
        find_member(path, place, identity);
    } else {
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
        assert!(found.members.is_empty());
    }
}

#[test]
fn writer() {
    // Serve only the parent test. Use this child's own identity for the replay.
    let Ok(cut) = std::env::var(CUT) else { return };
    let mut control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
    if control.peer_addr().is_err() {
        return;
    }
    control.set_read_timeout(Some(WITHIN)).unwrap();
    let mut request = [0; 5];
    control.read_exact(&mut request).unwrap();
    assert_eq!(&request, b"trial");
    let path = std::env::current_dir().unwrap().join("files");
    let recording = Recording::create_trial(&path).unwrap();
    let first = (saved::now().wall_ns / (60 * SECOND_NS) * 60 - 2) * SECOND_NS;
    let places = places(first);
    let run = Run {
        identity: places[0].run,
        boot: places[0].boot,
        shared: Shared::new(),
    };
    let sealer = Sealer::prepare(
        &recording,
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
    let mut appender = Appender::new(&recording, run, &start).unwrap();
    write_until(&recording, &start, &mut appender, &cut, &places, &control);
}

fn write_until(
    recording: &Recording,
    start: &AppenderStart<'_>,
    appender: &mut Appender,
    cut: &str,
    places: &[Place; 3],
    control: &UnixStream,
) {
    let stop = || stop(control, places[0].wall_ns);
    let mut replay = Replay::new(3);
    let pid = i32::try_from(std::process::id()).unwrap();
    let creation = creation(pid).unwrap();
    let timebase = Timebase::read().unwrap();
    let mut previous = None;
    for &place in places {
        let usage = crate::processes::read_usage(timebase, pid)
            .unwrap()
            .unwrap();
        let identity = ProcessIdentity {
            pid,
            unique_id: creation.unique_id,
            pid_version: creation.pid_version,
            start_awake_ns: usage.awake_ns_at_start,
        };
        let position = AppendPosition {
            boot: place.boot,
            run: place.run,
            tick: place.tick,
            part: Some(place.part),
        };
        let sample = &mut timed_sample(timebase, place, &mut previous);
        let mut journal = Journal::new(recording);
        let last = place.tick == 3;
        replay.sweep(
            sample,
            identity,
            usage,
            |_| {},
            |_, page| {
                journal.append(position, start, page);
                if last && cut == "partial" && journal.count == 1 {
                    stop();
                }
            },
        );
        if last && cut == "unpublished" {
            stop();
        }
        if !last || cut != "sample" {
            journal.publish(position, sample);
        }
        if last && cut == "published" {
            stop();
        }
        assert_eq!(appender.append(sample, program), Outcome::Written);
        assert_eq!(appender.position(place.tick), position);
        if last {
            stop();
        }
    }
}

fn timed_sample(timebase: Timebase, place: Place, previous: &mut Option<u64>) -> Second {
    let times = crate::recording::observation_times(timebase).unwrap();
    let mut sample = Second::new();
    sample.tick.tick = place.tick;
    sample.tick.wall_ns = place.wall_ns;
    sample.tick.awake_ns = times.awake_ns;
    sample.tick.continuous_ns = times.continuous_ns;
    sample.tick.elapsed_ns = previous
        .replace(times.continuous_ns)
        .map(|p| times.continuous_ns - p);
    sample
}

fn stop(mut control: &UnixStream, first: u64) -> ! {
    control.write_all(&first.to_ne_bytes()).unwrap();
    panic!("parent did not kill writer: {:?}", control.read(&mut [0]));
}
