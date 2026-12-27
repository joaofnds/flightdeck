//! Builds one hour or day file and exits (docs/recording-format.md, What the recording process
//! allocates), so the recording process never holds a builder's room.
//!
//! `recording_build --period hour|day --start N --stamp N --build HEX --inputs-past-bound N
//! --output PATH --input PATH...`
//!
//! `--build` names the build of the recording process that started it, which must be its own,
//! since a builder of another build may read and write the files otherwise; a program beside
//! the process replaced while it runs, as when Flightdeck is replaced, is one. It refuses
//! another, saying so on its standard error, and exits with `OTHER_BUILD_EXIT_STATUS`.
//! `--inputs-past-bound` counts the inputs the recording process listed past the build's bound
//! and left out. It prints what it left out on one line, as `left out: inputs N columns N apps N
//! groups N`, which the recording process reads, and exits 0, or prints why it failed to its
//! standard error and exits 1.
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use collector::recording::BUILD;
use recording_files::build_process::build_file;
use recording_files::lifecycle::OTHER_BUILD_EXIT_STATUS;
use recording_files::period::{Period, PeriodName};

#[cfg(feature = "incident-probe")]
#[path = "recording_build/descriptors.rs"]
mod descriptors;
#[cfg(feature = "incident-probe")]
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
    #[cfg(feature = "incident-probe")]
    if let [flag, _, mode] = &arguments[..]
        && flag == "--build"
        && matches!(
            mode.as_str(),
            "--descriptor-worker" | "--process-history-worker"
        )
    {
        return descriptors::run(mode == "--process-history-worker")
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
    let left_out = build_file(
        build.period,
        &build.inputs,
        build.name,
        build.inputs_past_bound,
        &build.output,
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
        inputs_past_bound: number("--inputs-past-bound")?,
        output: PathBuf::from(once("--output")?),
    })
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: recording_build --period hour|day --start N --stamp N --build HEX \
         --inputs-past-bound N --output PATH --input PATH...",
    )
}
