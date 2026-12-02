//! The collector's files mode, in test builds only: `collector --files PATH [--seconds N]`
//! records into the recording at `PATH` as docs/recording-format.md lays it out, with no ring,
//! no recorder and no persister. The acquisition thread appends each tick's second to the open
//! file, and a seal thread passes once a minute. Nothing the app runs passes `--files`, and a
//! release build has no such flag, until the switch.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use collector::clock::{self, Timebase};
use collector::collector::Collector;
use collector::cost::Meter;
use collector::diagnostics;
use collector::files::{FilesDictionary, SecondFill, facts_encode_of};
use collector::ring::ProgramReference;
use collector::schedule::Schedule;
use collector::tracker::EVENTS_PER_TICK_MAX;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::lifecycle::{
    Appender, AppenderStart, ChildBuild, Notice, Outcome, Recording, Sealer, SealerRun, Shared,
    no_steps,
};
use recording_files::retention::ClockReading;
use recording_files::second::Second;

use crate::stop;

const TICK_PERIOD_NS: u64 = 1_000_000_000;
/// How often the seal thread passes, and how often it looks whether the run has stopped.
const PASS_PERIOD: Duration = Duration::from_secs(60);
const STOP_LOOK: Duration = Duration::from_millis(200);

/// Records into the recording at `path` for `seconds` ticks, or until a stop is requested.
pub fn run(path: &Path, seconds: Option<u64>) -> io::Result<()> {
    let _stop = stop::Stop::install()?;
    let timebase = Timebase::read()?;
    let recording = match Recording::open(path) {
        Ok(recording) => recording,
        Err(refusal) => {
            diagnostics::error(format_args!("collector: {refusal}"));
            return Err(io::Error::other("the recording was refused"));
        }
    };
    let mut collector = Collector::new(timebase, Duration::ZERO)?;
    let mut meter = Meter::default();
    collector.read_system(&mut meter)?;
    let mut facts = vec![0; FACTS_BYTES_MAX];
    let facts_length = facts_encode_of(&collector, &mut facts);
    let now = reading(timebase)?;
    let run = run_identity()?;
    let shared = Shared::new();
    let builder = ChildBuild::new(&std::env::current_exe()?.with_file_name("recording_build"));
    let mut sealer = match Sealer::start(
        &recording,
        SealerRun {
            run,
            boot: now.boot,
            shared: Arc::clone(&shared),
        },
        builder,
        &now,
        &mut no_steps,
    ) {
        Ok(sealer) => sealer,
        Err(failure) => return Err(io::Error::other(format!("recovery: {failure:?}"))),
    };
    sealer.notices(report);
    let mut appender = Appender::new(
        &recording,
        &AppenderStart {
            run,
            boot: now.boot,
            retention_offset_ns: sealer.clock().offset_ns(),
            facts: &facts[..facts_length],
        },
        shared,
    )?;
    let mut acquisition = Acquisition {
        fill: SecondFill::new(&collector),
        dictionary: FilesDictionary::new(),
        second: Second::new(),
        meter,
    };
    let stopping = Arc::new(AtomicBool::new(false));
    let seal_thread = {
        let stopping = Arc::clone(&stopping);
        std::thread::Builder::new()
            .name("seal".to_owned())
            .spawn(move || seal_loop(&mut sealer, timebase, &stopping))?
    };
    let recorded = acquisition.record(&mut collector, &mut appender, timebase, seconds);
    appender.close();
    stopping.store(true, Ordering::Release);
    let passes = seal_thread
        .join()
        .map_err(|_| io::Error::other("the seal thread panicked"))?;
    recorded.and(passes)
}

/// What the acquisition thread keeps from tick to tick.
struct Acquisition {
    fill: SecondFill,
    dictionary: FilesDictionary,
    second: Second,
    meter: Meter,
}

impl Acquisition {
    /// Reads and appends a second each tick until `seconds` ticks or a stop.
    fn record(
        &mut self,
        collector: &mut Collector,
        appender: &mut Appender,
        timebase: Timebase,
        seconds: Option<u64>,
    ) -> io::Result<()> {
        let schedule = Schedule::starting_now(timebase.ticks(TICK_PERIOD_NS)?)?;
        let mut tick = 1;
        let mut paused = false;
        for _step in 0..u64::MAX {
            let deadline = schedule.deadline(tick);
            let waited = collector.wait_until_with_identity(
                deadline,
                EVENTS_PER_TICK_MAX,
                &mut self.meter,
                &mut self.dictionary,
            );
            if stopped(&waited) {
                return Ok(());
            }
            waited?;
            let times = collector::recording::observation_times(timebase)?;
            collector.read_battery(times.continuous_ns, &mut self.meter)?;
            collector.read_disks(times.continuous_ns, &mut self.meter)?;
            collector.read_system(&mut self.meter)?;
            collector.read_with_identity(&mut self.meter, &mut self.dictionary)?;
            self.fill
                .fill(&mut self.second, collector, tick, &times, files_entry);
            let dictionary = &self.dictionary;
            let outcome = appender.append(&self.second, |entry| dictionary.program(entry))?;
            if (outcome == Outcome::Paused) != paused {
                paused = outcome == Outcome::Paused;
                let state = if paused {
                    "paused, the disk is full"
                } else {
                    "resumed"
                };
                diagnostics::error(format_args!("collector: the recording is {state}"));
            }
            if seconds.is_some_and(|seconds| tick >= seconds) || stop::Stop::requested() {
                return Ok(());
            }
            tick = schedule.first_ahead_of(clock::now()).max(tick + 1);
        }
        unreachable!("the collector ran past its tick bound");
    }
}

/// The entry a program reference names in the run's own dictionary, the only dictionary the
/// files mode interns into.
fn files_entry(reference: ProgramReference) -> u32 {
    match reference.files_number() {
        Some(entry) => entry,
        None => unreachable!("the files mode interns only into its own dictionary"),
    }
}

/// Whether a wait ended for a stop rather than a failure.
fn stopped(waited: &io::Result<()>) -> bool {
    matches!(waited, Err(error) if error.kind() == io::ErrorKind::Interrupted)
        && stop::Stop::requested()
}

/// Passes once a minute until `stopping`, then once more, so a stop seals the run's last file.
fn seal_loop(
    sealer: &mut Sealer<ChildBuild>,
    timebase: Timebase,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let looks = PASS_PERIOD.as_millis() / STOP_LOOK.as_millis();
    for _pass in 0..u64::MAX {
        for _look in 0..looks {
            if stopping.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(STOP_LOOK);
        }
        let last = stopping.load(Ordering::Acquire);
        let passed = sealer.pass(&reading(timebase)?, &mut no_steps);
        assert!(passed.is_ok(), "only a test's steps crash a pass");
        sealer.notices(report);
        if last {
            return Ok(());
        }
    }
    unreachable!("the seal thread ran past its pass bound");
}

fn report(notice: Notice) {
    diagnostics::error(format_args!("collector: recording files: {notice:?}"));
}

/// The clocks now, and the boot as its wall time in seconds.
fn reading(timebase: Timebase) -> io::Result<ClockReading> {
    let times = collector::recording::observation_times(timebase)?;
    Ok(ClockReading {
        boot: boot_seconds()?,
        continuous_ns: times.continuous_ns,
        wall_ns: times.wall_ns,
    })
}

/// The wall time of this boot, in seconds, from `kern.boottime`.
fn boot_seconds() -> io::Result<u64> {
    #[repr(C)]
    struct Timeval {
        seconds: i64,
        microseconds: i32,
    }
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            old: *mut std::ffi::c_void,
            old_length: *mut usize,
            new: *const std::ffi::c_void,
            new_length: usize,
        ) -> i32;
    }
    let mut value = Timeval {
        seconds: 0,
        microseconds: 0,
    };
    let mut length = size_of::<Timeval>();
    // SAFETY: the name is NUL-ended, and `sysctlbyname` writes at most `length` bytes of ours.
    let status = unsafe {
        sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&raw mut value).cast(),
            &raw mut length,
            std::ptr::null(),
            0,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    u64::try_from(value.seconds).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// 128 random bits naming the run.
fn run_identity() -> io::Result<[u8; 16]> {
    unsafe extern "C" {
        fn getentropy(buffer: *mut u8, length: usize) -> i32;
    }
    let mut run = [0; 16];
    // SAFETY: the buffer is ours and its length is its own.
    if unsafe { getentropy(run.as_mut_ptr(), run.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(run)
}

/// The recording `--files` names in `arguments`, and the ticks `--seconds` asks for, where the
/// arguments ask for the files mode.
pub fn options(arguments: &[String]) -> Option<Result<(PathBuf, Option<u64>), String>> {
    if !arguments.iter().any(|argument| argument == "--files") {
        return None;
    }
    let usage = || "usage: collector --files PATH [--seconds N]".to_owned();
    let mut path = None;
    let mut seconds = None;
    for pair in arguments.chunks(2) {
        match pair {
            [flag, value] if flag == "--files" => path = Some(PathBuf::from(value)),
            [flag, value] if flag == "--seconds" => {
                seconds = Some(value.parse().map_err(|_| usage()));
            }
            _ => return Some(Err(usage())),
        }
    }
    let seconds = match seconds.transpose() {
        Ok(seconds) => seconds,
        Err(error) => return Some(Err(error)),
    };
    Some(path.ok_or_else(usage).map(|path| (path, seconds)))
}
