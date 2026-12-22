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
use recording_files::period::{DAY_MAGIC, HOUR_MAGIC, Part, ids as period_ids};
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
            Err(ReadError::Unreadable(error_kind)) => return Err(named(error_kind.into())),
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

/// The group a minute file's column belongs to, by what its id names and, for process
/// columns, its reading.
fn minute_group(id: u64) -> String {
    use minute_ids::Column;
    let Some(column) = minute_ids::column_of(id) else {
        return format!("unknown group {}", id >> 56);
    };
    match column {
        Column::Apps | Column::Groups => "tables: apps and groups".to_owned(),
        Column::AppSummary { measure } => format!("summaries: app {}", measure_name(measure)),
        Column::GroupSummary { measure } => {
            format!("summaries: group {}", measure_name(measure))
        }
        Column::MachineSummary { .. } => "summaries: whole Mac".to_owned(),
        Column::LineSummary { .. } => "summaries: whole-Mac lines".to_owned(),
        Column::Members => "summaries: member statuses".to_owned(),
        Column::LineCounts => "summaries: line counts".to_owned(),
        Column::Seconds => "seconds".to_owned(),
        Column::GroupSeconds(measure) => format!("seconds: group {}", measure_name(measure)),
        Column::Programs => "identity: programs".to_owned(),
        Column::Processes => "identity: processes".to_owned(),
        Column::Coalitions | Column::CoalitionPrograms => "identity: coalitions".to_owned(),
        Column::Labels => "identity: labels".to_owned(),
        Column::Machine(series) => format!("whole Mac: reading {}", series.reading),
        Column::ProcessPresence => "processes: presence".to_owned(),
        Column::ProcessValues(reading) => {
            let name = PROCESS_READING_NAMES.get(reading).copied().unwrap_or("?");
            format!("processes: values {name}")
        }
        Column::ProcessAbsences => "processes: absences".to_owned(),
        Column::ProcessAttribution => "processes: attribution".to_owned(),
        Column::ProcessNetwork => "processes: network".to_owned(),
        Column::CoalitionPresence => "coalitions: presence".to_owned(),
        Column::CoalitionValues(_) => "coalitions: values".to_owned(),
        Column::CoalitionAbsences => "coalitions: absences".to_owned(),
        Column::Events => "events".to_owned(),
    }
}

fn measure_name(measure: usize) -> &'static str {
    MEASURES.get(measure).map_or("?", |measure| measure.name)
}

/// The group an hour or day file's column belongs to: its table, or its level and part, by what
/// its id names.
fn period_group(entry: &Entry) -> String {
    match entry.id {
        period_ids::RUNS => return "tables: runs".to_owned(),
        period_ids::APPS => return "tables: apps".to_owned(),
        period_ids::GROUPS => return "tables: groups".to_owned(),
        period_ids::OLDEST_STAMP => return "coverage: oldest stamp".to_owned(),
        period_ids::SOURCES => return "coverage: source ranges".to_owned(),
        period_ids::LINE_COUNTS => return "summaries: line counts".to_owned(),
        _ => {}
    }
    let Some(level) = period_ids::level_of(entry.id) else {
        return format!("unknown group {}", entry.id >> 56);
    };
    if let Some((summarized, _)) = period_ids::machine_of(level, entry.id) {
        return if summarized.is_line() {
            format!("{level:?}: whole-Mac lines")
        } else {
            format!("{level:?}: whole Mac")
        };
    }
    let Some((groups, measure, part)) = period_ids::owner_of(level, entry.id) else {
        return format!("{level:?}: unknown column");
    };
    let owner = if groups { "groups" } else { "apps" };
    let part = match part {
        Part::Rank => "ranking",
        Part::Evidence => "member counts",
        Part::Index => "frames index",
        Part::Frames if entry.stored == STORED_FRAMES => "frames",
        Part::Frames => "frames (one stream)",
    };
    format!("{level:?}: {owner} {part} {}", measure_name(measure))
}
