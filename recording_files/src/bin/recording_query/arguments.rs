//! The words the command line gives, as the question they ask.
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use recording_files::apps::KeyKind;
use recording_files::level::{Level, PLOT_PIXELS_MAX, level_for};
use recording_files::names::WALL_DAY_END;
use recording_files::read::{By, Question};
use recording_files::retention::RetentionPeriod;
use recording_files::summary::measure_named;

use super::kind_name;

pub(super) struct Request {
    pub(super) recording: PathBuf,
    pub(super) seconds: Range<u64>,
    pub(super) level: Level,
    pub(super) question: Question,
    pub(super) measures: Vec<usize>,
    pub(super) rows: usize,
}

const FLAGS: usize = 11;
const ROWS: usize = 20;
/// The device pixels of an Overview plot at the default window.
const PLOT_PIXELS: u32 = 568;

/// The arguments as they are read, each none until its flag gives it.
#[derive(Default)]
struct Words {
    directory: Option<PathBuf>,
    from: Option<u64>,
    to: Option<u64>,
    readings: Option<Vec<usize>>,
    by: Option<By>,
    app: Option<(KeyKind, Vec<u8>)>,
    started_by: Option<(KeyKind, Vec<u8>)>,
    name: Option<String>,
    pid: Option<i32>,
    level: Option<Level>,
    rows: Option<usize>,
}

pub(super) fn arguments(mut words: impl Iterator<Item = OsString>) -> io::Result<Request> {
    let mut given = Words::default();
    // A flag given twice takes its last value, and no call needs more than each flag twice.
    for _pair in 0..2 * FLAGS {
        let Some(flag) = words.next() else {
            break;
        };
        let value = words.next().ok_or_else(usage)?;
        arguments_take(&mut given, &flag, &value).ok_or_else(usage)?;
    }
    if words.next().is_some() {
        return Err(usage());
    }
    arguments_request(given).ok_or_else(usage)
}

/// Keeps in `given` the value of one flag, none where the flag or its value is not known.
fn arguments_take(given: &mut Words, flag: &OsStr, value: &OsStr) -> Option<()> {
    if flag == "--directory" {
        given.directory = Some(PathBuf::from(value));
        return Some(());
    }
    if flag == "--app" {
        given.app = Some(app_parsed(value.as_bytes())?);
        return Some(());
    }
    if flag == "--started-by" {
        given.started_by = Some(app_parsed(value.as_bytes())?);
        return Some(());
    }

    let text = value.to_str()?;
    match flag.to_str()? {
        "--from" => given.from = Some(text.parse().ok()?),
        "--to" => given.to = Some(text.parse().ok()?),
        "--readings" => given.readings = Some(readings_parsed(text)?),
        "--by" => {
            given.by = Some(match text {
                "app" => By::App,
                "executable" => By::Executable,
                "process" => By::Process,
                "starter" => By::Starter,
                "started" => By::Started,
                _ => return None,
            });
        }
        "--name" if !text.is_empty() => given.name = Some(text.to_owned()),
        "--pid" => given.pid = Some(text.parse().ok()?),
        "--span" => {
            let span = text.parse::<u64>().ok()?;
            given.level = Some(
                *Level::ALL
                    .iter()
                    .find(|level| level.span_seconds() == span)?,
            );
        }
        "--rows" => given.rows = Some(text.parse().ok()?),
        _ => return None,
    }
    Some(())
}

/// The numbers of the measures `text` names, none where one has no such name or is there twice.
fn readings_parsed(text: &str) -> Option<Vec<usize>> {
    let mut measures = Vec::new();
    for name in text.split(',') {
        let measure = measure_named(name)?;
        if measures.contains(&measure) {
            return None;
        }
        measures.push(measure);
    }
    Some(measures)
}

/// The App an owner's line names as `kind:key`.
fn app_parsed(bytes: &[u8]) -> Option<(KeyKind, Vec<u8>)> {
    let colon = bytes.iter().position(|&byte| byte == b':')?;
    let (kind, key) = (&bytes[..colon], &bytes[colon.strict_add(1)..]);
    let kind = [KeyKind::Bundle, KeyKind::Executable, KeyKind::Ungrouped]
        .into_iter()
        .find(|&known| kind_name(known).as_bytes() == kind)?;
    Some((kind, key.to_vec()))
}

/// The request the flags in `given` make, none where one it needs is not there, or the range is
/// not one a recording can hold and a read takes.
fn arguments_request(given: Words) -> Option<Request> {
    let seconds = given.from?..given.to?;
    if seconds.is_empty() || seconds.end > WALL_DAY_END.strict_mul(86_400) {
        return None;
    }
    let length = seconds.end.strict_sub(seconds.start);
    let level = given
        .level
        .unwrap_or_else(|| level_for(length, PLOT_PIXELS));
    let length_max = match level {
        Level::Second => u64::from(PLOT_PIXELS_MAX).strict_mul(10),
        _ => RetentionPeriod::SECONDS_MAX,
    };
    if length > length_max {
        return None;
    }

    let measures = given.readings?;
    let mut question = Question::new(given.by?, &measures);
    if let Some(app) = given.app {
        question = question.of_app(app);
    }
    if let Some(app) = given.started_by {
        question = question.started_by(app);
    }
    if let Some(name) = given.name {
        question = question.named(&name);
    }
    if let Some(pid) = given.pid {
        question = question.of_process(pid);
    }
    Some(Request {
        recording: given.directory?,
        seconds,
        level,
        question,
        measures,
        rows: given.rows.unwrap_or(ROWS),
    })
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "recording_query --directory PATH --from SEC --to SEC --readings NAME[,NAME...] \
         --by app|executable|process|starter|started [--app KIND:KEY] [--started-by KIND:KEY] \
         [--name TEXT] [--pid PID] [--span 1|10|60|600|3600] [--rows COUNT]",
    )
}
