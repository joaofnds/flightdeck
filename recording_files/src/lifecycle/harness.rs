//! A Mac whose clocks a test sets, a recording process over a scratch directory, and a reader
//! that takes the files as docs/recording-format.md, Which file a reader takes, says, for the
//! lifecycle's tests.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use model::programs::Program;

use super::{
    Appender, AppenderStart, Crash, Failure, InProcessBuild, Outcome, Recording, Sealer, SealerRun,
    Shared, Step,
};
use crate::minute::MinuteFile;
use crate::names::{FileName, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::retention::{ClockReading, RetentionPeriod};
use crate::second::{
    Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Series,
    Tick, Usage,
};

pub(super) const SECOND_NS: u64 = 1_000_000_000;

/// The Mac's clocks, which a test steps.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mac {
    pub boot: u128,
    pub continuous_ns: u64,
    pub wall_ns: u64,
}

impl Mac {
    /// A Mac booted at `wall_seconds`, a minute ago.
    pub(super) fn booted_at(wall_seconds: u64) -> Self {
        Self {
            boot: 1,
            continuous_ns: 60 * SECOND_NS,
            wall_ns: (wall_seconds + 60) * SECOND_NS,
        }
    }

    pub(super) fn reading(&self) -> ClockReading {
        ClockReading {
            boot: self.boot,
            continuous_ns: self.continuous_ns,
            wall_ns: self.wall_ns,
        }
    }

    /// Lets `seconds` pass.
    pub(super) fn wait(&mut self, seconds: u64) {
        self.continuous_ns += seconds * SECOND_NS;
        self.wall_ns += seconds * SECOND_NS;
    }

    /// Sets the wall clock `seconds` ahead, or back where negative, as a user or NTP would.
    pub(super) fn step_wall(&mut self, seconds: i64) {
        self.wall_ns = self
            .wall_ns
            .checked_add_signed(seconds * i64::try_from(SECOND_NS).unwrap())
            .unwrap();
    }

    /// Restarts the Mac after it was off for `off_seconds`.
    pub(super) fn reboot(&mut self, off_seconds: u64) {
        self.wall_ns += off_seconds * SECOND_NS;
        // Each boot has a session of its own, whatever the wall clock reads.
        self.boot += 1;
        self.continuous_ns = 30 * SECOND_NS;
        self.wall_ns += 30 * SECOND_NS;
    }
}

/// The program every test process runs.
pub(super) fn programs(_: u32) -> Program<'static> {
    Program {
        executable_name: b"tool",
        app_path: Some(b"/Applications/Tool.app"),
    }
}

/// The second of tick `tick` read at the Mac's clocks, of `processes` processes.
pub(super) fn second_at(second: &mut Second, mac: &Mac, tick: u64, processes: i32) {
    second.clear();
    second.tick = Tick {
        tick,
        wall_ns: mac.wall_ns,
        continuous_ns: mac.continuous_ns,
        awake_ns: mac.continuous_ns,
        elapsed_ns: (tick > 0).then_some(SECOND_NS),
        sources: 0,
    };
    second.machine.push(MachineValue {
        series: Series {
            reading: 30,
            instance: 0,
        },
        value: i64::try_from(tick % 50).unwrap(),
    });
    for pid in 1..=processes {
        let mut values = [0; PROCESS_READINGS];
        values[0] = i64::try_from(tick % 7).unwrap() * 1_000_000;
        values[15] = 4 << 20;
        values[17] = 3;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid,
                unique_id: u64::try_from(pid).unwrap(),
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
    }
}

/// A recording process: the recording's lock, the appender and the sealer of one run.
pub(super) struct Process {
    pub recording: Recording,
    pub appender: Appender,
    pub sealer: Sealer<InProcessBuild>,
    pub run: [u8; 16],
}

impl Process {
    /// Starts a recording process of run `run` at `path` on `mac`, whose recovery `steps`
    /// watches.
    pub(super) fn start(
        path: &Path,
        mac: &Mac,
        run: [u8; 16],
        steps: &mut dyn FnMut(Step) -> Result<(), Crash>,
    ) -> Result<Self, Failure> {
        let recording = Recording::open(path).unwrap();
        let shared = Shared::new();
        let sealer = Sealer::start(
            &recording,
            SealerRun {
                run,
                boot: mac.boot,
                shared: Arc::clone(&shared),
            },
            InProcessBuild,
            &mac.reading(),
            steps,
        )?;
        let appender = Appender::new(
            &recording,
            &AppenderStart {
                run,
                boot: mac.boot,
                retention_offset_ns: sealer.clock().offset_ns(),
                facts: b"Mac17,8",
            },
            shared,
        )
        .unwrap();
        Ok(Self {
            recording,
            appender,
            sealer,
            run,
        })
    }

    pub(super) fn append(&mut self, second: &Second) -> Outcome {
        self.appender.append(second, programs).unwrap()
    }
}

/// A reading as a reader names it: its run, part and tick number.
pub(super) type Named = ([u8; 16], u32, u64);

/// The open files a reader listed in `open/`, each its name, minute of the day, run and part.
pub(super) type OpenListing = Vec<(String, u64, [u8; 16], u32)>;

/// The seconds a reader takes from the recording at `path`, each with how many times it took
/// it, reading `open/` first and the day directories after, a minute file in place of the open
/// file of its minute, run and part, and no minute file `expired` says the period no longer
/// keeps. `between` runs after the listing of `open/` and before the day directories are
/// listed, as a seal could.
pub(super) fn read_seconds(
    path: &Path,
    expired: &dyn Fn(u64) -> bool,
    between: &mut dyn FnMut(),
) -> BTreeMap<Named, u32> {
    for _attempt in 0..3 {
        let opens = open_listing(path);
        between();
        if let Some(seconds) = read_after(path, &opens, expired) {
            return seconds;
        }
    }
    panic!("a file listed was gone three times over");
}

/// A reader's listing of `open/`, its first step.
pub(super) fn open_listing(path: &Path) -> OpenListing {
    names(&path.join("open"))
        .into_iter()
        .filter_map(|name| match name_parse("open", &name) {
            Ok(FileName::Open {
                minute_of_day,
                run,
                part,
            }) => Some((name, minute_of_day, run, part)),
            _ => None,
        })
        .collect()
}

/// A reader's second step after it listed `opens`: the day directories, then the open files,
/// `None` where an open file listed is gone, so the reader lists again.
pub(super) fn read_after(
    path: &Path,
    opens: &OpenListing,
    expired: &dyn Fn(u64) -> bool,
) -> Option<BTreeMap<Named, u32>> {
    let mut seconds = BTreeMap::new();
    let mut sealed = Vec::new();
    for date in names(path) {
        if crate::names::day_of_date(&date).is_err() {
            continue;
        }
        for name in names(&path.join(&date)) {
            let Ok(FileName::Minute {
                wall_minute,
                run,
                part,
                stamp,
            }) = name_parse(&date, &name)
            else {
                continue;
            };
            sealed.push((wall_minute % 1_440, run, part));
            if expired(stamp) {
                continue;
            }
            let file = match std::fs::File::open(path.join(&date).join(&name)) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
                Err(error) => panic!("{error}"),
            };
            let mut minute = MinuteFile::read(&file).unwrap();
            let mut decoded = DecodedFile::new();
            minute.decode_whole(&file, &mut decoded).unwrap();
            add(&mut seconds, &decoded);
        }
    }
    for (name, minute_of_day, run, part) in opens {
        if sealed.contains(&(*minute_of_day, *run, *part)) {
            continue;
        }
        let file = match std::fs::File::open(path.join("open").join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => panic!("{error}"),
        };
        let mut decoded = DecodedFile::new();
        OpenFileReader::new().read(&file, &mut decoded);
        add(&mut seconds, &decoded);
    }
    Some(seconds)
}

fn add(seconds: &mut BTreeMap<Named, u32>, decoded: &DecodedFile) {
    for second in &decoded.seconds {
        *seconds
            .entry((decoded.run, decoded.part, second.tick.tick))
            .or_default() += 1;
    }
}

/// The names in the directory at `path`, none where it is gone.
pub(super) fn names(path: &Path) -> Vec<String> {
    match std::fs::read_dir(path) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

/// The files of the recording at `path` in its day directories, each its directory and name.
pub(super) fn files(path: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for date in names(path) {
        if crate::names::day_of_date(&date).is_ok() {
            for name in names(&path.join(&date)) {
                files.push((date.clone(), name));
            }
        }
    }
    files.sort();
    files
}

/// The part of a file's name after its last dot, such as `minute` or `hour`.
pub(super) fn extension(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or("")
}

/// The retention period a test's recording keeps.
pub(super) fn period_set(path: &Path, seconds: u64) {
    let root = crate::directory::Directory::open(path).unwrap();
    RetentionPeriod::from_seconds(seconds)
        .unwrap()
        .write(&root)
        .unwrap();
}

/// The path of a recording inside a scratch directory.
pub(super) fn recording_path(scratch: &Path) -> PathBuf {
    scratch.join("recording")
}
