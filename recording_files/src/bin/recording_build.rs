//! Seals one open file, or builds one hour or day file, and exits (docs/recording-format.md,
//! What the recording process allocates), so the recording process never holds a seal's or a
//! builder's room.
//!
//! `recording_build --period minute --boot HEX --clock-stamp N --input PATH`
//! `recording_build --period hour|day --start N --stamp N --inputs-past-bound N --output PATH
//! --input PATH...`
//!
//! A seal reads the open file at `--input` and writes its minute file beside it under the
//! minute's temporary name, stamped for the recording process of boot `--boot`, whose retention
//! clock's stamp is `--clock-stamp`. It prints on one line what it did, as `sealed: empty`,
//! `sealed: past range`, or `sealed: stamp N place N sync full` or `plain`.
//!
//! A build's `--inputs-past-bound` counts the inputs the recording process listed past the
//! build's bound and left out. It prints what it left out on one line, as `left out: inputs N
//! columns N apps N groups N`.
//!
//! Each reports to its standard output, which the recording process reads, and exits 0, or
//! prints why it failed to its standard error and exits 1.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use recording_files::build_process::{MinuteSeal, Sealed, Stamping, build_file};
use recording_files::directory::{Directory, Synced};
use recording_files::names::{FileName, name_parse};
use recording_files::period::{Period, PeriodName};

fn main() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let pairs = pairs_of(&arguments)?;
    if once(pairs, "--period")? == "minute" {
        let seal = seal_parsed(pairs)?;
        let sealed = seal_run(&seal)?;
        return seal_report(&mut io::stdout(), sealed);
    }
    let build = build_parsed(pairs)?;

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

/// The seal the arguments name.
struct Seal {
    stamping: Stamping,
    input: PathBuf,
}

/// Seals the open file `seal` names beside it.
fn seal_run(seal: &Seal) -> io::Result<Sealed> {
    let (Some(directory), Some(file)) = (seal.input.parent(), seal.input.file_name()) else {
        return Err(usage());
    };
    let name = file
        .to_str()
        .and_then(|file| match name_parse("open", file) {
            Ok(parsed @ FileName::Open { .. }) => Some(parsed.name()),
            _ => None,
        })
        .ok_or_else(usage)?;
    let directory = Directory::open(directory_or_here(directory))?;
    MinuteSeal::new().seal(&directory, &name, seal.stamping)
}

/// The directory a path's parent names, the current one where it names none.
fn directory_or_here(parent: &Path) -> &Path {
    if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    }
}

/// Writes the line that says what a seal did.
fn seal_report(out: &mut impl Write, sealed: Sealed) -> io::Result<()> {
    match sealed {
        Sealed::Empty => writeln!(out, "sealed: empty"),
        Sealed::PastRange => writeln!(out, "sealed: past range"),
        Sealed::Written {
            stamp,
            place,
            synced,
        } => {
            let sync = match synced {
                Synced::Full => "full",
                Synced::Plain => "plain",
            };
            writeln!(out, "sealed: stamp {stamp} place {place} sync {sync}")
        }
    }
}

/// The build the arguments name.
struct Build {
    period: Period,
    inputs: Vec<PathBuf>,
    name: PeriodName,
    inputs_past_bound: u64,
    output: PathBuf,
}

/// The arguments as flags each with its value, every flag one of those a seal or a build takes.
fn pairs_of(arguments: &[String]) -> io::Result<&[[String; 2]]> {
    let (pairs, rest) = arguments.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(usage());
    }
    let known = [
        "--period",
        "--start",
        "--stamp",
        "--inputs-past-bound",
        "--output",
        "--input",
        "--boot",
        "--clock-stamp",
    ];
    if pairs
        .iter()
        .any(|[flag, _]| !known.contains(&flag.as_str()))
    {
        return Err(usage());
    }
    Ok(pairs)
}

/// The value of the flag `name`, given once.
fn once<'pairs>(pairs: &'pairs [[String; 2]], name: &str) -> io::Result<&'pairs str> {
    let mut values = pairs.iter().filter(|[flag, _]| flag == name);
    match (values.next(), values.next()) {
        (Some([_, value]), None) => Ok(value),
        _ => Err(usage()),
    }
}

/// The value of the flag `name`, given once, as a decimal number.
fn number(pairs: &[[String; 2]], name: &str) -> io::Result<u64> {
    once(pairs, name)?.parse().map_err(|_| usage())
}

/// The seal `pairs` name: a boot, a clock stamp and one input, and no flag of a build.
fn seal_parsed(pairs: &[[String; 2]]) -> io::Result<Seal> {
    let seal_flags = ["--period", "--boot", "--clock-stamp", "--input"];
    if pairs
        .iter()
        .any(|[flag, _]| !seal_flags.contains(&flag.as_str()))
    {
        return Err(usage());
    }
    let boot = once(pairs, "--boot")?;
    if boot.len() != 32 {
        return Err(usage());
    }
    Ok(Seal {
        stamping: Stamping {
            boot: u128::from_str_radix(boot, 16).map_err(|_| usage())?,
            clock_stamp: number(pairs, "--clock-stamp")?,
        },
        input: PathBuf::from(once(pairs, "--input")?),
    })
}

/// The build `pairs` name. Every flag but `--input` is given once, each with a value, and no
/// flag of a seal.
fn build_parsed(pairs: &[[String; 2]]) -> io::Result<Build> {
    if pairs
        .iter()
        .any(|[flag, _]| flag == "--boot" || flag == "--clock-stamp")
    {
        return Err(usage());
    }
    let period = match once(pairs, "--period")? {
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
            start: number(pairs, "--start")?,
            stamp: number(pairs, "--stamp")?,
        },
        inputs_past_bound: number(pairs, "--inputs-past-bound")?,
        output: PathBuf::from(once(pairs, "--output")?),
    })
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: recording_build --period minute --boot HEX --clock-stamp N --input PATH, or \
         recording_build --period hour|day --start N --stamp N --inputs-past-bound N --output \
         PATH --input PATH...",
    )
}
