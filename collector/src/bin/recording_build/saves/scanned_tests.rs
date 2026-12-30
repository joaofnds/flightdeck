//! The saves of a real process's lists, asked for by the calls the worker makes at each tick.

use super::*;
use collector::clock::Timebase;
use collector::descriptors::stream::{Encoder, Samples};
use collector::descriptors::{Choices, History};
use collector::recording::retention_reading;
use recording_files::lifecycle::{AppendPosition, sensitive::descriptors::Store};
use recording_files::read::Place;
use recording_files::retention::RetentionPeriod;
use recording_files::second::{Attribution, ProcessIdentity, Second, SecondProcess, Usage};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const SOURCES: [Source; 2] = [Source::Files, Source::Network];
const GRANT: u128 = 7;
const RUN: [u8; 16] = [3; 16];

/// A recording of one process with a save due at every second tick.
struct Recording {
    root: PathBuf,
    child: Child,
    identity: ProcessIdentity,
    scans: PendingScans<2>,
    saves: Saves<2>,
    /// The wall minute every tick falls in, so only the count of ticks ends a batch.
    minute_ns: u64,
    ticks: Vec<Tick>,
}

impl Recording {
    fn new(name: &str) -> Self {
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
        let enrolled = History::new(choices, &mut [&mut child]).unwrap();
        let identity = enrolled.enrollment()[0].unwrap();
        let stores =
            SOURCES.map(|source| Store::start_minutes(&root, source, GRANT, &now()).unwrap());

        Self {
            root,
            child,
            identity,
            scans: PendingScans::eligible(stores, position(0), 1).unwrap(),
            saves: Saves::new(SOURCES, 2),
            minute_ns: now().wall_ns / MINUTE_NS * MINUTE_NS, // Floors to its start.
            ticks: Vec::new(),
        }
    }

    fn tick(&mut self) {
        let now = now();
        let mut second = Second::new();
        second.tick.tick = u64::try_from(self.ticks.len()).unwrap() + 1;
        second.tick.wall_ns = self.minute_ns + second.tick.tick;
        second.tick.continuous_ns = now.continuous_ns;
        second.processes.push(SecondProcess {
            identity: self.identity,
            program: 0,
            attribution: Attribution::App,
            usage: Usage::read([0; 18]),
        });
        let mut bytes = Encoder::buffer();
        Encoder::new(now.boot, None)
            .encode(position(second.tick.tick), &second, &mut bytes)
            .unwrap();
        let mut samples = Samples::empty();
        let (tick, part) = samples.read(&mut bytes.as_slice()).unwrap().unwrap();

        self.saves.before(&mut self.scans, &now, &tick);
        self.scans.scan_appended(&tick, part, &samples).unwrap();
        self.ticks.push(tick);
    }

    /// Ends the recording, and gives the archives to read back.
    fn finish(mut self) -> Archives {
        self.saves.finish(self.scans, &now()).unwrap();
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

    /// The names of the files `source` holds, each the time of its last tick.
    fn batches(&self, source: Source) -> Vec<u64> {
        let directory = self.root.join(match source {
            Source::Files => "trial-paths",
            Source::Network => "trial-peers",
        });
        let entries = std::fs::read_dir(directory).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut batches: Vec<_> = names.filter_map(|name| name.parse().ok()).collect();
        batches.sort_unstable();

        batches
    }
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
fn the_second_source_is_cut_with_the_first_and_starts_a_tick_later() {
    // Goal: no tick pays for both saves, and both archives keep the same minutes.
    // Method: tick to the first save and once more, and follow how far the second source is.
    let mut recording = Recording::new("second-source");

    let network = [(); 4].map(|()| {
        recording.tick();
        recording.saves.streams[1].saving
    });

    assert_eq!(
        network,
        [Saving::No, Saving::No, Saving::Cut, Saving::Started]
    );
    recording.finish();
}

#[test]
fn both_archives_end_their_batches_at_the_same_ticks() {
    // Goal: a second read back of one source has its neighbours in the other's batch too.
    // Method: tick to the first save, let the second source start its own, stop, and compare the
    // files, one of the first two ticks and one of the last two.
    let mut recording = Recording::new("same-batches");
    for _ in 0..4 {
        recording.tick();
    }

    let archives = recording.finish();

    let [files, network] = SOURCES.map(|source| archives.batches(source));
    assert_eq!(files.len(), 2);
    assert_eq!(files, network);
}

#[test]
fn a_stop_between_a_cut_and_its_start_keeps_every_tick() {
    // Goal: a recording that ends there loses neither the ticks before the cut nor the one after.
    // Method: tick to the first save, where the second source is cut and not started, and stop.
    let mut recording = Recording::new("stop-after-cut");
    for _ in 0..3 {
        recording.tick();
    }

    let archives = recording.finish();

    assert_eq!(SOURCES.map(|source| archives.kept(source)), [[1, 2, 3]; 2]);
}

#[test]
fn a_revocation_between_a_cut_and_its_start_leaves_the_other_source_whole() {
    // Goal: withdrawing one permission there costs the other source nothing.
    // Method: tick to the first save, withdraw the cut source, tick once more and stop.
    let mut recording = Recording::new("revoke-after-cut");
    for _ in 0..3 {
        recording.tick();
    }
    recording.scans.revoke(Source::Network).unwrap();
    recording.tick();

    let archives = recording.finish();

    assert_eq!(archives.kept(Source::Files), [1, 2, 3, 4]);
}
