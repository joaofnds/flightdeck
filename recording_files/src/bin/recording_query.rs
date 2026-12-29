//! Reads any reading of any process from a recording, and prints what it is asked for in order.
//!
//! `recording_query --directory PATH --from SEC --to SEC --readings NAME[,NAME...]
//!   --by app|executable|process|starter [--app KIND:KEY] [--started-by KIND:KEY] [--name TEXT]
//!   [--pid PID] [--span SECONDS] [--rows COUNT]`
//!
//! The half-open range is in Unix seconds. A reading is one of `second::PROCESS_READING_NAMES`,
//! or a sum of two of them the app ranks, `cpu_ns` or `disk_bytes`. `--by starter` counts each
//! process for the App that started it. `--app` takes an owner as it prints, such as
//! `bundle:/Applications/Brave Browser.app` or `executable:claude`, and `--started-by` keeps the
//! processes the App it names so started, its own among them. `--name` keeps the processes whose
//! executable or App shows the text in any case. `--span` is how many seconds each point of the
//! range covers, 1, 10, 60, 600 or 3600, a chart's of the range where none is given. `--rows` is
//! how many owners print for each reading, 20 where none is given.
//!
//! Output is tab separated. It opens with the span, how many seconds of the range the recording
//! holds, the nanoseconds they took, and whether every file of the range was read. Then each
//! reading has a line of its name and count of owners, and a line for each owner of the reading's
//! name, the owner's rank, kind and key, its pid, its value and its sum. The value is a counter's
//! mean change per second or a gauge's highest reading, and "-" where no reading gives one, which
//! is never a zero. Both kinds of line end with how many readings the value rests on, then how
//! many are not in it because they were missing, such as a first reading with nothing before it,
//! refused by macOS or a file's check, or dropped at a limit.
use std::io::{self, Write};

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{Evidence, Points, RankedOwner, RankedOwners, Reader, recording_check};
use recording_files::summary::measure;

#[path = "recording_query/arguments.rs"]
mod arguments;
use arguments::{Request, arguments};
#[cfg(test)]
#[path = "recording_query/tests.rs"]
mod tests;

fn main() -> io::Result<()> {
    let request = arguments(std::env::args_os().skip(1))?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    answer(&request, &mut output)?;
    output.flush()
}

fn answer(request: &Request, output: &mut impl Write) -> io::Result<()> {
    recording_check(&request.recording).map_err(unanswered)?;
    let mut points = Points::new(&[]).asking(request.question.clone());
    Reader::new()
        .read_at(
            &request.recording,
            request.seconds.clone(),
            request.level,
            &mut points,
        )
        .map_err(unanswered)?;

    for (index, &reading) in request.measures.iter().enumerate() {
        let owners = points
            .ranked(&request.question, reading)
            .map_err(unanswered)?;
        if index == 0 {
            writeln!(output, "span\t{}", request.level.span_seconds())?;
            writeln!(output, "seconds\t{}", owners.seconds())?;
            writeln!(output, "elapsed_ns\t{}", owners.elapsed_ns())?;
            let files = if points.incomplete() {
                "incomplete"
            } else {
                "complete"
            };
            writeln!(output, "files\t{files}")?;
        }
        answer_owners(measure(reading).name, &owners, request.rows, output)?;
    }
    Ok(())
}

fn answer_owners(
    name: &str,
    owners: &RankedOwners,
    rows: usize,
    output: &mut impl Write,
) -> io::Result<()> {
    let count = owners.ranked().len();
    let counts = counts_text(&owners.evidence());
    writeln!(output, "reading\t{name}\t{count}\t{counts}")?;
    for (index, owner) in owners.ranked().iter().take(rows).enumerate() {
        let read = owners.reading(owner);
        let (owner, pid) = owner_text(owner);
        let value = read
            .value
            .map_or_else(|| "-".to_owned(), |value| value.to_string());
        writeln!(
            output,
            "owner\t{name}\t{}\t{owner}\t{pid}\t{value}\t{}\t{}",
            index.strict_add(1),
            read.sum,
            counts_text(&read.evidence),
        )?;
    }
    Ok(())
}

/// The kind and key of `owner` as `--app` takes them, after those of what started it where the
/// question tells Apps apart by that, and its pid.
fn owner_text(owner: &RankedOwner) -> (String, String) {
    if let Some(started) = owner.started() {
        let [starter, app] = [started.starter, started.app].map(|(kind, key)| {
            let mut text = format!("{}:", kind_name(kind));
            model::byte_display::append(&mut text, key);
            text
        });
        return (format!("{starter} started {app}"), "-".to_owned());
    }
    let (key, pid) = match owner.process() {
        Some(process) => (process.executable_name, process.pid.to_string()),
        None => (owner.key.as_slice(), "-".to_owned()),
    };
    let mut text = format!("{}:", kind_name(owner.kind));
    model::byte_display::append(&mut text, key);
    (text, pid)
}

fn kind_name(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Bundle => "bundle",
        KeyKind::Executable => "executable",
        KeyKind::Ungrouped => "ungrouped",
        KeyKind::Process => "process",
        KeyKind::Started => "started",
    }
}

fn counts_text(evidence: &Evidence) -> String {
    let Evidence {
        measured,
        missing,
        refused,
        dropped,
    } = evidence;
    format!("{measured}\t{missing}\t{refused}\t{dropped}")
}

/// Why a question has no answer. A read past its memory bound gives no part of one.
fn unanswered(error: ReadError) -> io::Error {
    match error {
        ReadError::Refused => io::Error::new(
            io::ErrorKind::InvalidData,
            "a file of the recording failed its checks",
        ),
        ReadError::Unreadable(io::ErrorKind::OutOfMemory) => io::Error::new(
            io::ErrorKind::OutOfMemory,
            "the question needs more memory than a read may hold: ask a shorter range, a longer \
             span, or one App, name or pid",
        ),
        ReadError::Unreadable(kind) => kind.into(),
    }
}
