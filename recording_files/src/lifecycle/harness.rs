//! A Mac whose clocks a test sets, a recording process over a scratch directory, and a reader
//! that takes the files as docs/recording-format.md, Which file a reader takes, says, for the
//! lifecycle's tests.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use model::programs::Program;

use super::{
    Appender, AppenderStart, Build, Crash, Failure, InProcessBuild, Outcome, Recording, Run,
    Sealer, Shared, Step,
};
use crate::bounds::FACTS_BYTES_MAX;
use crate::facts::{Facts, facts_encode};
use crate::minute::MinuteFile;
use crate::names::{FileName, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::period::{Period, PeriodFile};
use crate::retention::{ClockReading, RetentionPeriod};
use crate::second::{
    Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Series,
    Tick, Usage,
};

pub(crate) const SECOND_NS: u64 = 1_000_000_000;

/// The Mac's clocks, which a test steps.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mac {
    pub boot: u128,
    pub continuous_ns: u64,
    pub wall_ns: u64,
}

impl Mac {
    /// A Mac booted at `wall_seconds`, a minute ago.
    pub(crate) fn booted_at(wall_seconds: u64) -> Self {
        Self {
            boot: 1,
            continuous_ns: 60 * SECOND_NS,
            wall_ns: (wall_seconds + 60) * SECOND_NS,
        }
    }

    pub(crate) fn reading(&self) -> ClockReading {
        ClockReading {
            boot: self.boot,
            continuous_ns: self.continuous_ns,
            wall_ns: self.wall_ns,
        }
    }

    /// Lets `seconds` pass.
    pub(crate) fn wait(&mut self, seconds: u64) {
        self.continuous_ns += seconds * SECOND_NS;
        self.wall_ns += seconds * SECOND_NS;
    }

    /// Sets the wall clock `seconds` ahead, or back where negative, as a user or NTP would.
    pub(crate) fn step_wall(&mut self, seconds: i64) {
        self.wall_ns = self
            .wall_ns
            .checked_add_signed(seconds * i64::try_from(SECOND_NS).unwrap())
            .unwrap();
    }

    /// Restarts the Mac after it was off for `off_seconds`.
    pub(crate) fn reboot(&mut self, off_seconds: u64) {
        self.wall_ns += off_seconds * SECOND_NS;
        // Each boot has a session of its own, whatever the wall clock reads.
        self.boot += 1;
        self.continuous_ns = 30 * SECOND_NS;
        self.wall_ns += 30 * SECOND_NS;
    }
}

/// The program every test process runs.
pub(crate) fn programs(_: u32) -> Program<'static> {
    Program {
        executable_name: b"tool",
        app_path: Some(b"/Applications/Tool.app"),
    }
}

/// The second of tick `tick` read at the Mac's clocks, of `processes` processes.
pub(crate) fn second_at(second: &mut Second, mac: &Mac, tick: u64, processes: i32) {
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
pub(crate) struct Process<Builder: Build = InProcessBuild> {
    pub recording: Recording,
    pub appender: Appender,
    pub sealer: Sealer<Builder>,
    pub run: [u8; 16],
}

impl Process {
    /// Starts a recording process of run `run` at `path` on `mac`, whose recovery `steps`
    /// watches.
    pub(crate) fn start(
        path: &Path,
        mac: &Mac,
        run: [u8; 16],
        steps: &mut dyn FnMut(Step) -> Result<(), Crash>,
    ) -> Result<Self, Failure> {
        Self::start_with_builder(path, mac, run, InProcessBuild, steps)
    }

    /// Starts a recording process as `start` does, whose files hold the machine's facts `facts`.
    pub(crate) fn start_with_facts(
        path: &Path,
        mac: &Mac,
        run: [u8; 16],
        facts: &[u8],
        steps: &mut dyn FnMut(Step) -> Result<(), Crash>,
    ) -> Result<Self, Failure> {
        Self::start_whole(path, mac, run, (facts, InProcessBuild), steps)
    }
}

impl<Builder: Build> Process<Builder> {
    /// Starts a recording process as `start` does, whose hour and day files `builder` writes.
    pub(crate) fn start_with_builder(
        path: &Path,
        mac: &Mac,
        run: [u8; 16],
        builder: Builder,
        steps: &mut dyn FnMut(Step) -> Result<(), Crash>,
    ) -> Result<Self, Failure> {
        let facts = Facts {
            model: Some(b"Mac17,8"),
            ..Facts::default()
        };
        let mut encoded = [0; FACTS_BYTES_MAX];
        let length = facts_encode(&facts, &mut encoded).unwrap();
        Self::start_whole(path, mac, run, (&encoded[..length], builder), steps)
    }

    fn start_whole(
        path: &Path,
        mac: &Mac,
        run: [u8; 16],
        (facts, builder): (&[u8], Builder),
        steps: &mut dyn FnMut(Step) -> Result<(), Crash>,
    ) -> Result<Self, Failure> {
        let recording = Recording::open(path).unwrap();
        let run_of = Run {
            identity: run,
            boot: mac.boot,
            shared: Shared::new(),
        };
        let sealer = Sealer::start(&recording, run_of.clone(), builder, &mac.reading(), steps)?;
        let start = AppenderStart {
            retention_offset_ns: sealer.clock().offset_ns(),
            facts,
        };
        let appender = Appender::new(&recording, run_of, &start).unwrap();
        Ok(Self {
            recording,
            appender,
            sealer,
            run,
        })
    }

    pub(crate) fn append(&mut self, second: &Second) -> Outcome {
        self.appender.append(second, programs)
    }
}

/// A reading as a reader names it: its run, part and tick number.
pub(crate) type Named = ([u8; 16], u32, u64);

/// The open files a reader listed in `open/`, each its name, minute of the day, run and part.
pub(crate) type OpenListing = Vec<(String, u64, [u8; 16], u32)>;

/// The seconds a reader takes from the recording at `path`, each with how many times it took
/// it, reading `open/` first and the day directories after, a minute file in place of the open
/// file of its minute, run and part, and no minute file `expired` says the period no longer
/// keeps.
pub(crate) fn read_seconds(path: &Path, expired: &dyn Fn(u64) -> bool) -> BTreeMap<Named, u32> {
    for _attempt in 0..3 {
        let opens = open_listing(path);
        if let Some(seconds) = read_after(path, &opens, expired) {
            return seconds;
        }
    }
    panic!("a file listed was gone three times over");
}

/// A reader's listing of `open/`, its first step.
pub(crate) fn open_listing(path: &Path) -> OpenListing {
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
pub(crate) fn read_after(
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
    for tick in &decoded.tables.ticks {
        *seconds
            .entry((decoded.tables.run, decoded.tables.part, tick.tick))
            .or_default() += 1;
    }
}

/// The names in the directory at `path`, none where it is gone.
pub(crate) fn names(path: &Path) -> Vec<String> {
    match std::fs::read_dir(path) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

/// The files of the recording at `path` in its day directories, each its directory and name.
pub(crate) fn files(path: &Path) -> Vec<(String, String)> {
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
pub(crate) fn extension(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or("")
}

/// The retention period a test's recording keeps.
pub(crate) fn period_set(path: &Path, seconds: u64) {
    let root = crate::directory::Directory::open(path).unwrap();
    RetentionPeriod::from_seconds(seconds)
        .unwrap()
        .write(&root)
        .unwrap();
}

/// The path of a recording inside a scratch directory.
pub(crate) fn recording_path(scratch: &Path) -> PathBuf {
    scratch.join("recording")
}

/// Changes the last byte of the first column of the hour file `file`.
pub(crate) fn column_damaged(file: &Path) {
    let mut bytes = std::fs::read(file).unwrap();
    let hour = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let entry = hour.columns().entries()[0];
    let last = usize::try_from(entry.offset + entry.stored_bytes - 1).unwrap();
    bytes[last] ^= 1;
    std::fs::write(file, bytes).unwrap();
}
