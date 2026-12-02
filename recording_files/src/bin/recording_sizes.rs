//! Prints where a minute, hour or day file's bytes go, by the groups of its columns
//! (docs/recording-format.md, The minute file and Hour and day files), so a size budget is
//! measured on real files rather than estimated. It reads only each file's header and column
//! directory, never a column, and prints names of columns, never their contents.
//!
//! `recording_sizes --file PATH [--file PATH...]`
//!
//! For each file it prints its length, its header's, and for each group the count of columns,
//! their stored bytes, their decompressed bytes and their values, largest first.
use std::collections::BTreeMap;
use std::env;
use std::io;
use std::path::{Path, PathBuf};

use recording_files::ReadError;
use recording_files::column::{ColumnFile, Entry, STORED_FRAMES, open_checked};
use recording_files::minute::{MINUTE_MAGIC, ids as minute_ids};
use recording_files::period::{DAY_MAGIC, HOUR_MAGIC, ids as period_ids};
use recording_files::second::PROCESS_READING_NAMES;
use recording_files::summary::MEASURES;

fn main() -> io::Result<()> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let mut files = Vec::new();
    for pair in arguments.chunks(2) {
        match pair {
            [flag, path] if flag == "--file" => files.push(PathBuf::from(path)),
            _ => return Err(usage()),
        }
    }
    if files.is_empty() {
        return Err(usage());
    }
    for path in &files {
        let mut column_file = ColumnFile::new();
        let kind = main_read(path, &mut column_file)?;
        print_sizes(path, &column_file, kind);
    }
    Ok(())
}

/// Reads the header and column directory of the file at `path` into `column_file`, giving
/// which kind of file it is, or an error that names the file.
fn main_read(path: &Path, column_file: &mut ColumnFile) -> io::Result<Kind> {
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let file = open_checked(path).map_err(named)?;
    for (magic, kind) in [
        (MINUTE_MAGIC, Kind::Minute),
        (HOUR_MAGIC, Kind::Period),
        (DAY_MAGIC, Kind::Period),
    ] {
        match column_file.read(&file, magic) {
            Ok(()) => return Ok(kind),
            Err(ReadError::Refused) => {}
            Err(ReadError::Unreadable(kind)) => return Err(named(kind.into())),
        }
    }
    Err(named(io::Error::new(
        io::ErrorKind::InvalidData,
        "not a minute, hour or day file this build reads, or a damaged one",
    )))
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: recording_sizes --file PATH [--file PATH...]",
    )
}

#[derive(Clone, Copy)]
enum Kind {
    Minute,
    Period,
}

/// The totals of one group of columns.
#[derive(Default)]
struct Totals {
    columns: u64,
    stored: u64,
    decompressed: u64,
    values: u64,
}

fn print_sizes(path: &Path, file: &ColumnFile, kind: Kind) {
    let mut groups: BTreeMap<String, Totals> = BTreeMap::new();
    for entry in file.entries() {
        let name = match kind {
            Kind::Minute => minute_group(entry.id),
            Kind::Period => period_group(entry),
        };
        let totals = groups.entry(name).or_default();
        totals.columns += 1;
        totals.stored += u64::from(entry.stored_bytes);
        totals.decompressed += u64::from(entry.decompressed_bytes);
        totals.values += u64::from(entry.value_count);
    }
    let first_column = file
        .entries()
        .iter()
        .map(|entry| u64::from(entry.offset))
        .min()
        .unwrap_or(file.length());
    println!(
        "{}: {} bytes, header {} bytes, {} columns",
        path.display(),
        file.length(),
        first_column,
        file.entries().len()
    );
    let mut sorted: Vec<(String, Totals)> = groups.into_iter().collect();
    sorted.sort_by_key(|(_, totals)| std::cmp::Reverse(totals.stored));
    println!("  stored     decompressed  values      columns  group");
    for (name, totals) in &sorted {
        println!(
            "  {:>10} {:>12}  {:>10}  {:>7}  {}",
            totals.stored, totals.decompressed, totals.values, totals.columns, name
        );
    }
}

/// The group a minute file's column belongs to, by the top byte of its id and, for process
/// columns, its reading.
fn minute_group(id: u64) -> String {
    let group = id >> 56;
    match group {
        1 => "tables: apps and groups".to_owned(),
        2 => format!("summaries: app {}", measure_name(id)),
        3 => format!("summaries: group {}", measure_name(id)),
        4 => "summaries: whole Mac".to_owned(),
        5 => "seconds".to_owned(),
        6 => match id {
            minute_ids::PROGRAMS => "identity: programs".to_owned(),
            minute_ids::PROCESSES => "identity: processes".to_owned(),
            minute_ids::COALITIONS => "identity: coalitions".to_owned(),
            minute_ids::LABELS => "identity: labels".to_owned(),
            _ => "identity: other".to_owned(),
        },
        7 => format!("whole Mac: reading {}", (id >> 32) & 0xFF_FFFF),
        8 => process_group(id),
        9 => match id {
            minute_ids::COALITION_PRESENCE => "coalitions: presence".to_owned(),
            minute_ids::COALITION_ABSENCES => "coalitions: absences".to_owned(),
            _ if (id >> 16) & 0xFF == 1 => "coalitions: values".to_owned(),
            _ => "coalitions: other".to_owned(),
        },
        10 => "events".to_owned(),
        _ => format!("group {group}"),
    }
}

fn process_group(id: u64) -> String {
    let reading = usize::try_from(id & 0xFFFF).unwrap_or(usize::MAX);
    let name = PROCESS_READING_NAMES.get(reading).copied().unwrap_or("?");
    match id {
        minute_ids::PROCESS_PRESENCE => "processes: presence".to_owned(),
        minute_ids::PROCESS_ABSENCES => "processes: absences".to_owned(),
        minute_ids::PROCESS_ATTRIBUTION => "processes: attribution".to_owned(),
        _ if (id >> 16) & 0xFF == 1 => format!("processes: values {name}"),
        _ => "processes: other".to_owned(),
    }
}

fn measure_name(id: u64) -> &'static str {
    let measure = usize::try_from(id & 0xFF).unwrap_or(usize::MAX);
    MEASURES.get(measure).map_or("?", |measure| measure.name)
}

/// The group an hour or day file's column belongs to: its table, or its level and part.
fn period_group(entry: &Entry) -> String {
    match entry.id {
        period_ids::RUNS => return "tables: runs".to_owned(),
        period_ids::APPS => return "tables: apps".to_owned(),
        period_ids::GROUPS => return "tables: groups".to_owned(),
        _ => {}
    }
    let Some(level) = period_ids::level_of(entry.id) else {
        return format!("group {}", entry.id >> 56);
    };
    let section = (entry.id >> 48) & 0xFF;
    let owner = match section {
        1 => return format!("{level:?}: whole Mac"),
        2 => "apps",
        3 => "groups",
        _ => return format!("{level:?}: section {section}"),
    };
    let part = match entry.id & 0xFF {
        0 => "ranking",
        1 => "frames index",
        2 if entry.stored == STORED_FRAMES => "frames",
        2 => "frames (one stream)",
        _ => "other",
    };
    format!("{level:?}: {owner} {part} {}", measure_name(entry.id >> 8))
}
