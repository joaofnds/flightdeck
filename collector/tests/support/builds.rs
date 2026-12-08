//! What a test of the recording process's hour builds starts from: a recording whose next start
//! builds an hour, and a collector beside a builder of the test's choosing.

use std::path::{Path, PathBuf};

use model::programs::Program;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{
    Appender, AppenderStart, BUILD_DEADLINE, ChildBuild, Outcome, Recording, Run, Sealer, Shared,
    no_steps,
};
use recording_files::retention::ClockReading;
use recording_files::second::{Second, Tick};

const SECOND_NS: u64 = 1_000_000_000;

/// Writes, into a new recording at `path`, the open file of a run that ended without a seal
/// in the hour before this one, an hour that has ended and has no hour file.
pub fn open_file_of_an_ended_hour(path: &Path) {
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let past = ClockReading {
        boot: 1,
        continuous_ns: 3_600 * SECOND_NS,
        wall_ns: (now_s / 3_600 - 1) * 3_600 * SECOND_NS + 600 * SECOND_NS,
    };
    let recording = Recording::open(path).unwrap();
    let run = Run {
        identity: [7; 16],
        boot: past.boot,
        shared: Shared::new(),
    };
    let builder = ChildBuild::new(
        Path::new("/usr/bin/false"),
        collector::recording::BUILD,
        BUILD_DEADLINE,
        never,
    )
    .unwrap();
    let sealer = Sealer::start(&recording, run.clone(), builder, &past, &mut no_steps).unwrap();
    let mut facts = [0; FACTS_BYTES_MAX];
    let facts_length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &facts[..facts_length],
    };
    let mut appender = Appender::new(&recording, run, &start).unwrap();
    let mut second = Second::new();
    for tick in 0..2 {
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: past.wall_ns + tick * SECOND_NS,
            continuous_ns: past.continuous_ns + tick * SECOND_NS,
            awake_ns: past.continuous_ns + tick * SECOND_NS,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: 0,
        };
        let outcome = appender.append(&second, |_| Program {
            executable_name: b"tool",
            app_path: None,
        });
        assert_eq!(outcome, Outcome::Written);
    }
    // A process that another test of this process starts shares the lock's descriptor until it
    // runs its program, so the lock can outlive `recording` and refuse the process the test starts
    // next. Without its file, that process locks a new one.
    std::fs::remove_file(path.join("lock")).unwrap();
}

/// A run that never stops.
fn never() -> bool {
    false
}

/// A copy of the collector `collector` in `directory`, with `builder` beside it under the
/// builder's name, so every build runs `builder`. The builder is linked, not copied, since macOS
/// kills a copy of a program of its own at its start.
pub fn collector_beside_builder(collector: &Path, directory: &Path, builder: &Path) -> PathBuf {
    let copy = directory.join("collector");
    std::fs::copy(collector, &copy).unwrap();
    std::os::unix::fs::symlink(builder, directory.join("recording_build")).unwrap();
    copy
}
