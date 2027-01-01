//! The saves of a real process's lists, in a session that ends a batch at each wall minute as the
//! recorder's does.

use super::*;
use collector::descriptors::stream::Encoder;
use collector::descriptors::{Choices, History as Enrolled};
use recording_files::read::Place;
use recording_files::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Usage,
};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SOURCES: [Source; 2] = [Source::Files, Source::Network];
const GRANT: u128 = 7;
const RUN: [u8; 16] = [3; 16];
const MINUTE_NS: u64 = 60_000_000_000;

/// A recording of one process, with two ticks in each wall minute.
struct Recording {
    root: PathBuf,
    child: Child,
    identity: ProcessIdentity,
    session: Box<Session<2>>,
    /// The wall minute of the first tick.
    minute_ns: u64,
    ticks: Vec<Tick>,
}

impl Recording {
    /// A recorder's, which saves once a minute.
    fn new(name: &str) -> Self {
        Self::saving_every(name, 60)
    }

    fn saving_every(name: &str, flush_ticks: u8) -> Self {
        let root = scratch::directory().join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        // It ends once the pipe closes, so a test that fails leaves none behind.
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let choices = Choices {
            files: true,
            network: true,
        };
        let enrolled = Enrolled::new(choices, &mut [&mut child]).unwrap();
        let identity = enrolled.enrollment()[0].unwrap();
        let stores =
            SOURCES.map(|source| Store::start_minutes(&root, source, GRANT, &now()).unwrap());
        let start = Start {
            device: 0,
            inode: 0,
            boot: now().boot,
            run: RUN,
            files: 0,
            network: 0,
            only: None,
            model_holder: None,
            flush_ticks,
        };

        Self {
            root,
            child,
            identity,
            session: Session::new(&start, stores).unwrap(),
            minute_ns: now().wall_ns / MINUTE_NS * MINUTE_NS, // Floors to its start.
            ticks: Vec::new(),
        }
    }

    fn tick(&mut self) {
        let now = now();
        let mut second = Second::new();
        second.tick.tick = u64::try_from(self.ticks.len()).unwrap() + 1;
        let minutes = u64::try_from(self.ticks.len() / 2).unwrap(); // Floors to whole minutes.
        second.tick.wall_ns = self.minute_ns + minutes * MINUTE_NS + second.tick.tick;
        second.tick.continuous_ns = now.continuous_ns;
        second.processes.push(SecondProcess {
            identity: self.identity,
            program: 0,
            attribution: Attribution::App,
            usage: Usage::read([0; PROCESS_READINGS]),
        });
        let mut bytes = Encoder::buffer();
        Encoder::new(now.boot, None)
            .encode(position(second.tick.tick), &second, &[], &mut bytes)
            .unwrap();
        let mut samples = Samples::empty();
        let (tick, part) = samples.read(&mut bytes.as_slice()).unwrap().unwrap();

        self.session.scan(&now, &tick, part, &samples).unwrap();
        self.ticks.push(tick);
    }

    /// Ends the recording, and gives the archives to read back.
    fn finish(mut self) -> Archives {
        self.session
            .saves
            .finish(self.session.scans, &now())
            .unwrap();
        drop(self.child.stdin.take());
        self.child.wait().unwrap();

        Archives {
            root: self.root,
            identity: self.identity,
            ticks: self.ticks,
        }
    }
}

struct Archives {
    root: PathBuf,
    identity: ProcessIdentity,
    ticks: Vec<Tick>,
}

impl Archives {
    /// The ticks `source` holds the process's list of.
    fn kept(&self, source: Source) -> Vec<u64> {
        let period = RetentionPeriod::DEFAULT;
        let mut store = Store::open_minutes(&self.root, source, GRANT, &now(), period).unwrap();
        let mut held = |tick: &Tick| {
            let place = Place {
                boot: now().boot,
                run: RUN,
                part: 0,
                tick: tick.tick,
                wall_ns: tick.wall_ns,
            };
            store
                .lookup_interval(&now(), place, self.identity, tick.continuous_ns, |_, _| ())
                .is_ok()
        };

        let held = self.ticks.iter().filter(|tick| held(tick));
        held.map(|tick| tick.tick).collect()
    }
}

/// The names of the files the archive of `source` holds, each the time of its last tick.
fn batches(root: &Path, source: Source) -> Vec<u64> {
    let directory = root.join(match source {
        Source::Files => "trial-paths",
        Source::Network => "trial-peers",
    });
    let entries = std::fs::read_dir(directory).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut batches: Vec<_> = names.filter_map(|name| name.parse().ok()).collect();
    batches.sort_unstable();

    batches
}

fn now() -> ClockReading {
    retention_reading(Timebase::read().unwrap()).unwrap()
}

fn position(tick: u64) -> AppendPosition {
    AppendPosition {
        run: RUN,
        boot: now().boot,
        tick,
        part: Some(0),
    }
}

#[test]
fn a_minute_is_saved_over_several_seconds() {
    // Goal: no second of the recorder's pays for a whole save. Method: tick into the next minute
    // and once more, which starts both saves, and find neither source saved within its two
    // seconds of rests, for as long as a save without them takes many times over.
    const RESTS: Duration = Duration::from_secs(2);
    let mut recording = Recording::new("spread");
    let start = Instant::now();
    for _ in 0..4 {
        recording.tick();
    }

    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(10));
        for source in SOURCES {
            assert!(batches(&recording.root, source).is_empty() || start.elapsed() >= RESTS);
        }
    }

    let archives = recording.finish();
    assert_eq!(
        SOURCES.map(|source| batches(&archives.root, source).len()),
        [2; 2]
    );
}

#[test]
fn a_trial_that_saves_every_few_ticks_takes_no_rest() {
    // Goal: its saves end before the next is due. Method: save after two ticks and time the file
    // of the first source, which two seconds of rests would precede. A busy Mac can hold one up
    // for longer, so one quick save of five shows that saves do not rest.
    const RESTS: Duration = Duration::from_secs(2);
    let quick = |attempt: u8| {
        let mut recording = Recording::saving_every(&format!("no-rest-{attempt}"), 2);
        let start = Instant::now();
        for _ in 0..3 {
            recording.tick();
        }
        while batches(&recording.root, Source::Files).is_empty() && start.elapsed() < RESTS {
            std::thread::sleep(Duration::from_millis(1));
        }

        let took = start.elapsed();
        recording.finish();
        took < RESTS
    };

    assert!((0..5).any(quick));
}

#[test]
fn both_archives_end_their_batches_at_the_same_ticks() {
    // Goal: a second read back of one source has its neighbours in the other's batch too.
    // Method: tick to the first save and past it while the saves rest, stop, and compare the files,
    // one of the first two ticks and one of the last two.
    let mut recording = Recording::new("same-batches");
    for _ in 0..4 {
        recording.tick();
    }

    let archives = recording.finish();

    let [files, network] = SOURCES.map(|source| batches(&archives.root, source));
    assert_eq!(files.len(), 2);
    assert_eq!(files, network);
}

#[test]
fn a_stop_while_the_saves_rest_keeps_every_tick() {
    // Goal: a recording that ends there loses neither the ticks of the saves nor the one after.
    // Method: tick to the first save, which rests before any of it is on disk while the second
    // source is cut and not started, and stop.
    let mut recording = Recording::new("stop-at-rest");
    for _ in 0..3 {
        recording.tick();
    }

    let archives = recording.finish();

    assert_eq!(SOURCES.map(|source| archives.kept(source)), [[1, 2, 3]; 2]);
}

#[test]
fn a_revocation_while_the_saves_rest_leaves_the_other_source_whole() {
    // Goal: withdrawing one permission there costs the other source nothing.
    // Method: tick to the first save, withdraw one source, tick once more and stop.
    let mut recording = Recording::new("revoke-at-rest");
    for _ in 0..3 {
        recording.tick();
    }
    recording.session.scans.revoke(Source::Network).unwrap();
    recording.tick();

    let archives = recording.finish();

    assert_eq!(archives.kept(Source::Files), [1, 2, 3, 4]);
}
