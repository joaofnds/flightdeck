//! Builds one hour or day file and exits (docs/recording-format.md, What the recording process
//! allocates), so the recording process never holds a builder's room.
//!
//! `recording_build --period hour|day --start N --stamp N --build HEX --cpu-ppm N
//! --inputs-past-bound N --output PATH --input PATH...`
//!
//! `--build` names the build of the recording process that started it, which must be its own,
//! since a builder of another build may read and write the files otherwise; a program beside
//! the process replaced while it runs, as when Flightdeck is replaced, is one. It refuses
//! another, saying so on its standard error, and exits with `OTHER_BUILD_EXIT_STATUS`.
//! `--cpu-ppm` is the share of one core at full speed the build may use, in millionths, which it
//! keeps by resting between its reads.
//! `--inputs-past-bound` counts the inputs the recording process listed past the build's bound
//! and left out. It prints what it left out on one line, as `left out: inputs N columns N apps N
//! groups N`, which the recording process reads, and exits 0, or prints why it failed to its
//! standard error and exits 1.
use std::io::{self, Write};
use std::os::unix::process::parent_id;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use collector::clock::Timebase;
use collector::cost::full_speed;
use collector::recording::BUILD;
use recording_files::build_process::{Clock, Pace, build_file};
use recording_files::lifecycle::OTHER_BUILD_EXIT_STATUS;
use recording_files::period::{Period, PeriodName};

#[cfg(feature = "process-history")]
#[path = "recording_build/descriptors.rs"]
mod descriptors;
#[cfg(feature = "process-history")]
#[path = "recording_build/saves.rs"]
mod saves;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    // The build is read before any other argument, since another build may lay them out
    // otherwise, and a caller that names none is of a build before this check.
    let of = main_of(&arguments);
    if of != Some(BUILD) {
        eprintln!(
            "recording_build: the recording process is of build {}, not this builder's build \
             {BUILD:016x}",
            of.map_or_else(|| "unnamed".to_owned(), |of| format!("{of:016x}"))
        );
        return ExitCode::from(OTHER_BUILD_EXIT_STATUS);
    }
    #[cfg(feature = "process-history")]
    if let [flag, _, mode] = &arguments[..]
        && flag == "--build"
        && let Some(worker) = descriptors::Mode::parse(mode)
    {
        return descriptors::run(worker)
            .map_or_else(|error| failed(&error), |()| ExitCode::SUCCESS);
    }
    let build = match parsed(&arguments) {
        Ok(build) => build,
        Err(error) => return failed(&error),
    };

    match main_build(&build) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failed(&error),
    }
}

/// Builds the file `build` names and prints what it left out.
fn main_build(build: &Build) -> io::Result<()> {
    let clock = RecorderClock {
        started: Instant::now(),
        timebase: Timebase::read()?,
    };
    let pace = Pace::new(Box::new(clock), build.cpu_ppm);
    let left_out = build_file(
        build.period,
        &build.inputs,
        build.name,
        build.inputs_past_bound,
        &build.output,
        Some(&Rc::new(pace)),
    )?;

    writeln!(
        io::stdout(),
        "left out: inputs {} columns {} apps {} groups {}",
        left_out.inputs,
        left_out.columns,
        left_out.apps,
        left_out.groups
    )
}

/// The process macOS gives the children of one that has exited.
const LAUNCHD: u32 = 1;
/// How often a resting build looks whether its recording process is gone. Most rests last about a
/// second, so the looks wake the Mac little more than the rests do.
const RECORDER_LOOK: Duration = Duration::from_secs(1);

/// The clock of a build for the recording process that started this one. It counts the build's CPU
/// at full speed, since macOS runs the app's builder on slow cores, where the same share of a
/// core's time makes an hour's file more than twice as late.
struct RecorderClock {
    started: Instant,
    timebase: Timebase,
}

impl Clock for RecorderClock {
    fn cpu_ns(&self) -> io::Result<u64> {
        full_speed::own_cpu_ns(self.timebase)
    }

    fn awake_ns(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Fails once the recording process is gone, since the next start has the file written again
    /// and nobody waits for this one.
    fn rest(&self, rest_ns: u64) -> io::Result<()> {
        let mut left = Duration::from_nanos(rest_ns);
        while !left.is_zero() {
            let look = left.min(RECORDER_LOOK);
            std::thread::sleep(look);
            if parent_id() == LAUNCHD {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            left -= look;
        }
        Ok(())
    }
}

/// The build the first `--build` of `arguments` names in hexadecimal, or `None` where there is
/// none or it names no number.
fn main_of(arguments: &[String]) -> Option<u64> {
    let (pairs, _) = arguments.as_chunks::<2>();
    let [_, value] = pairs.iter().find(|[flag, _]| flag == "--build")?;
    u64::from_str_radix(value, 16).ok()
}

/// Says why the build failed and gives the status of a failure.
fn failed(error: &io::Error) -> ExitCode {
    eprintln!("recording_build: {error}");
    ExitCode::FAILURE
}

/// The build the arguments name.
struct Build {
    period: Period,
    inputs: Vec<PathBuf>,
    name: PeriodName,
    cpu_ppm: u32,
    inputs_past_bound: u64,
    output: PathBuf,
}

/// The build `arguments` name. Every flag but `--input` is given once, each with a value.
fn parsed(arguments: &[String]) -> io::Result<Build> {
    let (pairs, rest) = arguments.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(usage());
    }
    let once = |name: &str| -> io::Result<&str> {
        let mut values = pairs.iter().filter(|[flag, _]| flag == name);
        match (values.next(), values.next()) {
            (Some([_, value]), None) => Ok(value),
            _ => Err(usage()),
        }
    };
    let number = |name: &str| -> io::Result<u64> { once(name)?.parse().map_err(|_| usage()) };
    let known = [
        "--period",
        "--start",
        "--stamp",
        "--build",
        "--cpu-ppm",
        "--inputs-past-bound",
        "--output",
        "--input",
    ];
    if pairs
        .iter()
        .any(|[flag, _]| !known.contains(&flag.as_str()))
    {
        return Err(usage());
    }
    let period = match once("--period")? {
        "hour" => Period::Hour,
        "day" => Period::Day,
        _ => return Err(usage()),
    };
    let inputs = pairs
        .iter()
        .filter(|[flag, _]| flag == "--input")
        .map(|[_, path]| PathBuf::from(path))
        .collect();
    Ok(Build {
        period,
        inputs,
        name: PeriodName {
            start: number("--start")?,
            stamp: number("--stamp")?,
        },
        cpu_ppm: number("--cpu-ppm")?
            .try_into()
            .ok()
            .filter(|cpu_ppm| (1..=1_000_000).contains(cpu_ppm))
            .ok_or_else(usage)?,
        inputs_past_bound: number("--inputs-past-bound")?,
        output: PathBuf::from(once("--output")?),
    })
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: recording_build --period hour|day --start N --stamp N --build HEX \
         --cpu-ppm N --inputs-past-bound N --output PATH --input PATH...",
    )
}

#[cfg(test)]
#[path = "recording_build/tests.rs"]
mod tests;
