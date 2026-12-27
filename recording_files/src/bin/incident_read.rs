//! Reads one private, stationary incident recording for docs/incident-reconstruction.md.
//! Keep open/ even when empty, with just one copy of each part (open or sealed).
//! The half-open interval is in Unix seconds. Output is tab separated, with no header.
//! A tick, event or row starts with wall ns, run, part and tick. A tick adds awake and
//! continuous ns, process rows left out, dropped starts, execs and exits, then refused
//! and gone counts across the host. A missing count prints as "-". Reject duplicate wall
//! nanoseconds because the rank format identifies each tick by wall ns alone.
//! Events and rows add pid, unique id, pid version, start awake ns and
//! the probe name or "-". Events end with kind, number and notice codes from the file.
//! A sealed minute keeps no order between the events of one second but one process's own, so there
//! the number is the reader's.
//! An extended exit adds a lifetime line with the same place and process, event number,
//! user, system, start and exit ns, parent ID and original version, first and last image
//! ticks and watched ID. A reason replaces a missing reading. Only exits with evidence
//! have this line.
//! Where only a minimum is known, the user, system and start fields hold
//! "minimum-user-ns:N", "minimum-system-ns:N" and "minimum-reason:REASON", which are
//! never numbers, so a reader that takes numeric fields as final CPU skips them.
//! Rows end with user ns, system ns, written bytes and attribution. An absence takes the
//! place of a number. Rank lines give scope, wall ns, owner kind, probe name, measure,
//! sum, known, unknown and mean per second, with "-" for an unavailable field.
//! Ranks come from the production query for the entire executable named by a selected
//! process. The pid filter applies to individual rows and events only.
//! Compare row and lifetime lines for named probes with detail-row and detail-lifetime
//! lines from the paged process query. Both use the same fields and pid filter.
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::directory::{Directory, Listing};
use recording_files::exit::ExitCPU;
use recording_files::minute::MinuteFile;
use recording_files::names::{FileName, Name, WALL_DAY_END, date_name, name_parse};
use recording_files::open_file::{DecodedFile, OpenFileReader, OpenTables};
use recording_files::read::incident::{Incident, Record, Selection};
use recording_files::read::{Points, RankedOwners, Reader};
use recording_files::second::{
    Attribution, DISK_WRITTEN_BYTES, PROCESS_READINGS, ProcessIdentity, SYSTEM_NS, USER_NS, Usage,
};
use recording_files::summary::MEASURES;

#[cfg(test)]
#[path = "incident_read/tests.rs"]
mod tests;

fn main() -> io::Result<()> {
    let request = arguments(std::env::args_os().skip(1))?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    inspect(&request.path, &request.pids, request.seconds, &mut output)?;
    output.flush()
}

struct Request {
    path: PathBuf,
    pids: Vec<i32>,
    seconds: Range<u64>,
}

fn arguments(mut words: impl Iterator<Item = OsString>) -> io::Result<Request> {
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "incident_read --directory PATH --pids PID[,PID...] --from SEC --to SEC (1-120 s)",
        )
    };
    let mut path = None;
    let mut pids = Vec::new();
    let mut from = None;
    let mut to = None;
    for _pair in 0..4 {
        let flag = words.next().ok_or_else(usage)?;
        let value = words.next().ok_or_else(usage)?;
        let text = || value.to_str().ok_or_else(usage);
        match flag.to_str() {
            Some("--directory") => path = Some(PathBuf::from(value)),
            Some("--pids") => {
                for part in text()?.split(',') {
                    let pid = part.parse::<i32>().map_err(|_| usage())?;
                    if pid <= 0 || pids.len() == 512 {
                        return Err(usage());
                    }
                    pids.push(pid);
                }
            }
            Some("--from") => from = Some(text()?.parse::<u64>().map_err(|_| usage())?),
            Some("--to") => to = Some(text()?.parse::<u64>().map_err(|_| usage())?),
            _ => return Err(usage()),
        }
    }
    let seconds = from.ok_or_else(usage)?..to.ok_or_else(usage)?;
    if words.next().is_some()
        || pids.is_empty()
        || seconds.is_empty()
        || seconds.end > WALL_DAY_END * 86_400
        || seconds.end - seconds.start > 120
    {
        return Err(usage());
    }
    Ok(Request {
        path: path.ok_or_else(usage)?,
        pids,
        seconds,
    })
}

fn inspect(
    path: &Path,
    pids: &[i32],
    seconds: Range<u64>,
    output: &mut impl Write,
) -> io::Result<()> {
    // Release the whole-file decoder before the query reserves its own buffers.
    for probe in inspect_files(path, pids, &seconds, output)? {
        inspect_detail(path, pids, &seconds, probe, output)?;
        inspect_ranks(path, seconds.clone(), probe, output)?;
    }
    Ok(())
}

fn inspect_detail(
    path: &Path,
    pids: &[i32],
    seconds: &Range<u64>,
    probe: &str,
    output: &mut impl Write,
) -> io::Result<()> {
    let selection = Selection {
        kind: KeyKind::Executable,
        app: probe.as_bytes(),
        executable: probe.as_bytes(),
        seconds: seconds.clone(),
        held: None,
    };
    let mut incident = Incident::open(path, selection).map_err(read_error)?;
    for _page in 0..incident.pages_max() {
        let page = incident.page().map_err(read_error)?;
        for row in page.rows {
            if !pids.contains(&row.identity.pid) {
                continue;
            }

            let place = row.place;
            let run = u128::from_be_bytes(place.run);
            let process = inspect_identity(&row.identity, probe);
            let place = format!(
                "{}\t{run:032x}\t{}\t{}",
                place.wall_ns, place.part, place.tick
            );
            match row.record {
                Record::Sample {
                    usage, attribution, ..
                } => {
                    write!(output, "detail-row\t{place}\t{process}")?;
                    inspect_sample(&usage, attribution, output)?;
                }
                Record::Exit {
                    number,
                    evidence: Some(exit),
                    ..
                } => {
                    write!(output, "detail-lifetime\t{place}\t{process}\t{number}")?;
                    inspect_exit(&exit, output)?;
                }
                Record::Exit { evidence: None, .. } => {}
            }
        }

        let Some(next) = page.continuation else {
            return Ok(());
        };
        incident = next;
    }

    Err(io::Error::other("incident query exceeded its page bound"))
}

fn inspect_files(
    path: &Path,
    pids: &[i32],
    seconds: &Range<u64>,
    output: &mut impl Write,
) -> io::Result<BTreeSet<&'static str>> {
    let mut probes = BTreeSet::new();
    let mut parts = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let root = Directory::open(path)?;
    let mut decoded = DecodedFile::new();
    let mut reader = OpenFileReader::new();
    let days = seconds.start / 86_400..seconds.end.div_ceil(86_400); // floors to the first day
    for name in std::iter::once(Name::text("open")).chain(days.map(date_name)) {
        let directory = match root.open_real_directory(&name) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound && name.as_str() != "open" => {
                continue;
            }
            Err(error) => return Err(error),
        };
        for part in inspect_parts(&directory, name.as_str())? {
            let file = directory.open_regular(&part.name())?;
            match part {
                FileName::Open { .. } => {
                    let recovered = reader.read(&file, &mut decoded);
                    if let Some(error) = recovered.unreadable {
                        return Err(error.into());
                    }
                    if !recovered.header || recovered.stopped_early {
                        return Err(io::Error::other("incomplete incident part"));
                    }
                    part.open_check(&decoded.tables)?;
                }
                FileName::Minute { .. } => {
                    let mut minute = MinuteFile::read(&file).map_err(read_error)?;
                    part.minute_check(minute.header())?;
                    minute
                        .decode_whole(&file, &mut decoded)
                        .map_err(read_error)?;
                }
                FileName::Day { .. } | FileName::Hour { .. } => continue,
            }
            let tables = &decoded.tables;
            if !parts.insert((tables.run, tables.wall_minute, tables.part)) {
                return Err(io::Error::other("duplicate incident part"));
            }
            inspect_ticks(&decoded, pids, seconds, &mut probes, &mut seen, output)?;
        }
    }
    Ok(probes)
}

fn read_error(error: ReadError) -> io::Error {
    match error {
        ReadError::Refused => io::ErrorKind::InvalidData.into(),
        ReadError::Unreadable(kind) => kind.into(),
    }
}

fn inspect_parts(directory: &Directory, name: &str) -> io::Result<Vec<FileName>> {
    let mut parts = Vec::new();
    let listed = Listing::new().list(directory, 128, |entry| {
        if let Ok(part @ (FileName::Open { .. } | FileName::Minute { .. })) =
            name_parse(name, entry)
        {
            parts.push(part);
        }
    })?;
    if listed.past_bound {
        return Err(io::Error::other(
            "more than 128 files in an incident directory",
        ));
    }
    parts.sort_by(|left, right| left.name().as_str().cmp(right.name().as_str()));
    Ok(parts)
}

fn inspect_ticks(
    file: &DecodedFile,
    pids: &[i32],
    seconds: &Range<u64>,
    probes: &mut BTreeSet<&'static str>,
    seen: &mut BTreeSet<u64>,
    output: &mut impl Write,
) -> io::Result<()> {
    let tables = &file.tables;
    let run = u128::from_be_bytes(tables.run);
    for (tick, second) in tables.ticks.iter().zip(&file.seconds) {
        let wall_second = tick.wall_ns / 1_000_000_000; // floors to the containing second
        if !seconds.contains(&wall_second) {
            continue;
        }
        if !seen.insert(tick.wall_ns) {
            return Err(io::Error::other("ambiguous wall nanosecond in incident"));
        }
        let place = format!(
            "{}\t{run:032x}\t{}\t{}",
            tick.wall_ns, tables.part, tick.tick
        );
        write!(
            output,
            "tick\t{place}\t{}\t{}",
            tick.awake_ns, tick.continuous_ns
        )?;
        let gauges = &file.machine[position(second.machine.start)?..position(second.machine.end)?];
        for name in [
            "process_rows_left_out",
            "dropped_starts",
            "dropped_execs",
            "dropped_exits",
            "processes_refused",
            "processes_gone",
        ] {
            let code = recording_files::machine::code(name);
            if let Some(gauge) = gauges.iter().find(|value| value.series.reading == code) {
                write!(output, "\t{}", gauge.value)?;
            } else {
                write!(output, "\t-")?;
            }
        }
        writeln!(output)?;
        inspect_events(file, second.events.clone(), &place, pids, probes, output)?;
        for index in second.processes.clone() {
            let row = &file.process_rows[position(index)?];
            if let Some(process) = inspect_process(tables, row.process, pids, probes)? {
                write!(output, "row\t{place}\t{process}")?;
                inspect_sample(&row.usage, row.attribution, output)?;
            }
        }
    }
    Ok(())
}

fn inspect_sample(
    usage: &Usage<PROCESS_READINGS>,
    attribution: Attribution,
    output: &mut impl Write,
) -> io::Result<()> {
    writeln!(
        output,
        "\t{}\t{}\t{}\t{attribution:?}",
        reading(usage, USER_NS),
        reading(usage, SYSTEM_NS),
        reading(usage, DISK_WRITTEN_BYTES),
    )
}

fn inspect_events(
    file: &DecodedFile,
    events: Range<u32>,
    place: &str,
    pids: &[i32],
    probes: &mut BTreeSet<&'static str>,
    output: &mut impl Write,
) -> io::Result<()> {
    for index in events {
        let event = &file.events[position(index)?];
        if let Some(process) = inspect_process(&file.tables, event.process, pids, probes)? {
            writeln!(
                output,
                "event\t{place}\t{process}\t{}\t{}\t{}",
                event.kind, event.number, event.noticed
            )?;
            if let Some(exit) = &event.exit {
                write!(output, "lifetime\t{place}\t{process}\t{}", event.number)?;
                inspect_exit(exit, output)?;
            }
        }
    }

    Ok(())
}

fn inspect_exit(
    exit: &recording_files::exit::ExitEvidence,
    output: &mut impl Write,
) -> io::Result<()> {
    match exit.cpu {
        ExitCPU::Verified(cpu) => {
            for value in [cpu.user_ns, cpu.system_ns, cpu.start_awake_ns] {
                match value {
                    Some(value) => write!(output, "\t{value}")?,
                    None => write!(output, "\tOverflow")?,
                }
            }
        }
        ExitCPU::Minimum {
            user_ns,
            system_ns,
            reason,
        } => write!(
            output,
            "\tminimum-user-ns:{user_ns}\tminimum-system-ns:{system_ns}\tminimum-reason:{reason:?}"
        )?,
        ExitCPU::Unavailable(reason) => write!(output, "\t{reason:?}\t-\t-")?,
    }
    match exit.exit_awake_ns {
        Ok(value) => write!(output, "\t{value}")?,
        Err(reason) => write!(output, "\t{reason:?}")?,
    }
    match exit.parent {
        Some(parent) => write!(
            output,
            "\t{}\t{}",
            parent.unique_id, parent.original_pid_version
        )?,
        None => write!(output, "\t-\t-")?,
    }
    match exit.image {
        Ok(image) => write!(output, "\t{}\t{}", image.first_tick, image.last_tick)?,
        Err(reason) => write!(output, "\t{reason:?}\t-")?,
    }

    match exit.watched_unique_id {
        Some(id) => writeln!(output, "\t{id}"),
        None => writeln!(output, "\t-"),
    }
}

fn position(index: u32) -> io::Result<usize> {
    usize::try_from(index).map_err(io::Error::other)
}

fn inspect_process(
    tables: &OpenTables,
    index: u32,
    pids: &[i32],
    probes: &mut BTreeSet<&'static str>,
) -> io::Result<Option<String>> {
    let process = &tables.processes[position(index)?];
    let identity = &process.identity;
    if !pids.contains(&identity.pid) {
        return Ok(None);
    }
    let mut name = "-";
    if let Some(program) = process.program {
        let executable = &tables.programs[position(program)?].executable_name;
        let bytes = DecodedFile::text(&tables.program_text, executable);
        for probe in ["fd_probe_a", "fd_probe_b", "fd_probe_pair"] {
            if probe.as_bytes() == bytes {
                if tables.programs[position(program)?].app_path.is_some() {
                    return Err(io::Error::other("run the workload outside an app bundle"));
                }
                probes.insert(probe);
                name = probe;
            }
        }
    }
    Ok(Some(inspect_identity(identity, name)))
}

fn inspect_identity(identity: &ProcessIdentity, name: &str) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{name}",
        identity.pid, identity.unique_id, identity.pid_version, identity.start_awake_ns
    )
}

fn reading(usage: &Usage<PROCESS_READINGS>, index: usize) -> String {
    assert_eq!(usage.has(index), usage.absences[index].is_none());
    match usage.absences[index] {
        Some(absence) => format!("{absence:?}"),
        None => usage.values[index].to_string(),
    }
}

fn inspect_ranks(
    path: &Path,
    seconds: Range<u64>,
    probe: &str,
    output: &mut impl Write,
) -> io::Result<()> {
    let measures = [0, 5]; // CPU and bytes written in MEASURES.
    let app = (KeyKind::Executable, probe.as_bytes().to_vec());
    let mut points =
        Points::with_app_alone(&[], app.clone(), &measures).with_groups(app, &measures);
    Reader::new()
        .read_seconds(path, seconds, &mut points)
        .map_err(read_error)?;
    for measure in measures {
        let name = MEASURES[measure].name;
        let apps = points.ranked_apps(measure).map_err(read_error)?;
        let groups = points.ranked_groups(measure).map_err(read_error)?;
        rank(&apps, "range\t-\tapp", probe, name, output)?;
        rank(&groups, "range\t-\tgroup", probe, name, output)?;
        for index in 0..points.count() {
            let place = points.place(index);
            let wall = place.wall_ns;
            let apps = points
                .ranked_apps_of(measure, place.name())
                .map_err(read_error)?;
            let groups = points
                .ranked_groups_of(measure, place.name())
                .map_err(read_error)?;
            rank(&apps, &format!("tick\t{wall}\tapp"), probe, name, output)?;
            rank(
                &groups,
                &format!("tick\t{wall}\tgroup"),
                probe,
                name,
                output,
            )?;
        }
    }
    Ok(())
}

fn rank(
    owners: &RankedOwners,
    scope: &str,
    probe: &str,
    measure: &str,
    output: &mut impl Write,
) -> io::Result<()> {
    for owner in owners.ranked() {
        if owner.kind == KeyKind::Executable && owner.key == probe.as_bytes() {
            let reading = owners.reading(owner);
            let known = reading
                .known
                .map_or_else(|| "-".to_owned(), |value| value.to_string());
            let value = reading
                .value
                .map_or_else(|| "-".to_owned(), |mean| mean.to_string());
            writeln!(
                output,
                "rank\t{scope}\t{probe}\t{measure}\t{}\t{known}\t{}\t{value}",
                reading.sum, reading.unknown
            )?;
        }
    }
    Ok(())
}
