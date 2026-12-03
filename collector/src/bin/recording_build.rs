//! Builds one hour or day file and exits (docs/recording-format.md, What the recording process
//! allocates), so the recording process never holds a builder's room.
//!
//! `recording_build --period hour|day --start N --stamp N --inputs-past-bound N --output PATH
//! --input PATH...`
//!
//! `--inputs-past-bound` counts the inputs the recording process listed past the build's bound
//! and left out. It prints what it left out on one line, as `left out: inputs N columns N apps N
//! groups N`, which the recording process reads, and exits 0, or prints why it failed to its
//! standard error and exits 1.
use std::io::{self, Write};
use std::path::PathBuf;

use recording_files::build_process::build_file;
use recording_files::period::{Period, PeriodName};

fn main() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let build = parsed(&arguments)?;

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
        "usage: recording_build --period hour|day --start N --stamp N --inputs-past-bound N \
         --output PATH --input PATH...",
    )
}
