//! Writes a recording from text that states its readings, so a check of what a window draws
//! from the recording can name the reading it expects. `recording_files::stated` gives the
//! text's statements.
//!
//! `recording_write --readings PATH --output PATH`
//!
//! `--readings` names the text and `--output` the recording's folder, which must not exist
//! yet. It prints the seconds it wrote and exits 0, or prints why it wrote none to its standard
//! error, leaves no folder and exits 1.
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use recording_files::stated::{TEXT_BYTES_MAX, write};

/// The arguments one run reads: two flags, each with its value.
const ARGUMENTS_MAX: usize = 4;

fn main() -> ExitCode {
    match run() {
        Ok(seconds) => {
            println!("wrote {seconds} seconds");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("recording_write: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Writes the recording the arguments name and answers the seconds written.
fn run() -> Result<u64, String> {
    let (readings, output) = arguments()?;
    let file = std::fs::File::open(&readings)
        .map_err(|error| format!("{}: {error}", readings.display()))?;
    let mut text = String::new();
    // One byte past the bound is read, so that a longer text is refused and not cut short.
    let limit = u64::try_from(TEXT_BYTES_MAX)
        .map_err(|error| error.to_string())?
        .saturating_add(1);
    file.take(limit)
        .read_to_string(&mut text)
        .map_err(|error| format!("{}: {error}", readings.display()))?;

    write(&text, &output)
}

/// The paths of the text and of the recording's folder.
fn arguments() -> Result<(PathBuf, PathBuf), String> {
    let mut readings = None;
    let mut output = None;
    let mut arguments = std::env::args_os().skip(1).take(ARGUMENTS_MAX + 1);
    for _flag in 0..=ARGUMENTS_MAX / 2 {
        let Some(flag) = arguments.next() else {
            break;
        };
        let value = arguments.next().map(PathBuf::from);
        let named = match flag.to_str() {
            Some("--readings") => &mut readings,
            Some("--output") => &mut output,
            _ => return Err(format!("unknown flag {}", flag.display())),
        };
        if named.is_some() {
            return Err(format!("{} is given twice", flag.display()));
        }
        *named = Some(value.ok_or_else(|| format!("{} needs a path", flag.display()))?);
    }

    match (readings, output) {
        (Some(readings), Some(output)) => Ok((readings, output)),
        _ => Err("usage: recording_write --readings PATH --output PATH".to_owned()),
    }
}
