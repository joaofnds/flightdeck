//! Stands in for the collector under a driven window: it writes seconds a text states, each as its
//! second passes, so a check knows every reading the window will show live, and when.
//!
//! `recording_play --readings PATH --began WALL_SECOND --files PATH --until-input-ends`
//!
//! The text's statements are those `recording_files::stated` gives, whose wall seconds here only
//! say how far apart the seconds stand. Four more are for a text that is played:
//!
//! - `now`: the second stated next is the one the play begins at, `--began`. The seconds before it
//!   are written at once, as a recording made earlier. Without it the first second is that one.
//! - `pause REASON`: the recorder says it paused, and why, until the next second.
//! - `stop [REASON]`: the recorder exits with code 1, saying why where a reason is given.
//!
//! After the last second it repeats, its readings unchanged, until the input ends. A play started
//! again, as the app starts its recorder after a stop, goes on from the second it is by then.
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use collector::files::told::{self, Apps, Cores, LINE_BYTES_MAX, Progress, Readings, Reason};
use recording_files::stated::{TEXT_BYTES_MAX, Writing};
use recording_files::work::WorkSum;

/// The arguments one run reads: three flags with a value and one without.
const ARGUMENTS_MAX: usize = 7;
/// The seconds the last one repeats at most, a week of them.
const REPEATS_MAX: u64 = 7 * 86_400;

const USAGE: &str = "usage: recording_play --readings PATH --began WALL_SECOND --files PATH \
                     --until-input-ends";

fn main() -> ExitCode {
    match run() {
        Ok(()) | Err(Ended::Input) => ExitCode::SUCCESS,
        Err(Ended::Stopped(reason)) => {
            if !reason.is_empty() {
                let line = format!("{}{reason}", told::STOPPED);
                if let Err(error) = tell(&line) {
                    eprintln!("recording_play: {error}");
                }
            }
            ExitCode::FAILURE
        }
    }
}

/// Why a play ended before its last second.
enum Ended {
    /// The app that started it is done with it.
    Input,
    Stopped(String),
}

impl From<String> for Ended {
    fn from(reason: String) -> Self {
        Self::Stopped(reason)
    }
}

struct Options {
    readings: PathBuf,
    began: u64,
    files: PathBuf,
}

fn run() -> Result<(), Ended> {
    tell(told::PROTOCOL)?;
    let options = options(std::env::args_os().skip(1).take(ARGUMENTS_MAX + 1))?;
    let text = readings(&options.readings)?;
    let steps = steps(&text)?;
    let input = input_ends()?;
    // A folder that is there already holds what an earlier start of this play wrote.
    let resumed = options.files.join("open").exists();
    let started = now()?;
    let session = started.as_nanos();
    let mut playing = Playing {
        writing: Writing::open(&options.files, session)?,
        input,
        offset: offset(&steps, options.began)?,
        skip_through: if resumed { started.as_secs() } else { 0 },
        run_owed: false,
        progress: Progress::default(),
        work: WorkSum::new(),
        wall_second_last: None,
    };

    tell(told::RECORDING)?;
    for step in &steps {
        playing.step(step)?;
    }
    let Some(last) = steps.iter().rev().find_map(Step::second) else {
        unreachable!("steps refuses a text with no second");
    };
    playing.repeat(last)?;
    Ok(())
}

/// One thing the text has the recorder do.
#[derive(Debug, PartialEq, Eq)]
enum Step<'text> {
    /// The statements before any second and those that begin a run.
    Setting(&'text str),
    Second(StatedSecond<'text>),
    Pause(&'text str),
    Stop(&'text str),
}

#[derive(Debug, PartialEq, Eq)]
struct StatedSecond<'text> {
    /// `second`, `wake` or `miss`.
    statement: &'text str,
    wall_second: u64,
    /// The readings and processes it states.
    lines: Vec<&'text str>,
    /// Whether the play begins at it.
    now: bool,
}

impl<'text> Step<'text> {
    fn second(&self) -> Option<&StatedSecond<'text>> {
        match self {
            Self::Second(second) => Some(second),
            Self::Setting(_) | Self::Pause(_) | Self::Stop(_) => None,
        }
    }
}

/// What `text` states, in its order, each second with its readings.
fn steps(text: &str) -> Result<Vec<Step<'_>>, String> {
    let mut steps = Vec::new();
    let mut now = false;
    for line in text.lines().map(str::trim) {
        let (statement, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match statement {
            "" => {}
            _ if statement.starts_with('#') => {}
            "now" => now = true,
            "pause" => steps.push(Step::Pause(rest)),
            "stop" => steps.push(Step::Stop(rest)),
            "cpus" | "run" => steps.push(Step::Setting(line)),
            "second" | "wake" | "miss" => {
                let wall_second = rest
                    .parse()
                    .map_err(|_| format!("{rest:?} is not a whole number"))?;
                steps.push(Step::Second(StatedSecond {
                    statement,
                    wall_second,
                    lines: Vec::new(),
                    now: std::mem::take(&mut now),
                }));
            }
            _ => match steps.last_mut() {
                Some(Step::Second(second)) => second.lines.push(line),
                _ => return Err(format!("{statement} comes before any second")),
            },
        }
    }

    if !steps.iter().any(|step| step.second().is_some()) {
        return Err("the text states no second".into());
    }
    Ok(steps)
}

/// What the text's wall seconds are past the play's, whose first is `began`.
fn offset(steps: &[Step<'_>], began: u64) -> Result<i64, String> {
    let mut seconds = steps.iter().filter_map(Step::second);
    let mut first = None;
    let begins = seconds.find(|second| {
        first.get_or_insert(second.wall_second);
        second.now
    });
    let Some(stated) = begins.map(|second| second.wall_second).or(first) else {
        unreachable!("steps refuses a text with no second");
    };
    let offset = i128::from(began) - i128::from(stated);
    i64::try_from(offset).map_err(|_| "the text's seconds are too far from now".into())
}

struct Playing {
    writing: Writing,
    /// Gives nothing until the input ends.
    input: Receiver<()>,
    offset: i64,
    /// The wall second up to which this start leaves the text to an earlier one.
    skip_through: u64,
    /// Whether the text began another run since the second written last.
    run_owed: bool,
    progress: Progress,
    work: WorkSum,
    wall_second_last: Option<u64>,
}

impl Playing {
    fn step(&mut self, step: &Step<'_>) -> Result<(), Ended> {
        match step {
            Step::Setting("run") => self.run_owed = true,
            Step::Setting(line) => self.writing.state(line)?,
            Step::Second(second) => {
                let wall_second = self.wall_second(second.wall_second)?;
                self.second(second, wall_second)?;
            }
            // A stop or a pause an earlier start came to is behind this one.
            Step::Pause(_) | Step::Stop(_) if self.wall_second_last.is_none() => {}
            Step::Pause(reason) => tell(&format!("{}{reason}", told::PAUSED))?,
            Step::Stop(reason) => {
                self.writing.end()?;
                return Err(Ended::Stopped((*reason).to_owned()));
            }
        }
        Ok(())
    }

    fn wall_second(&self, stated: u64) -> Result<u64, String> {
        let shifted = stated.checked_add_signed(self.offset);
        shifted.ok_or_else(|| format!("second {stated} falls before 1970"))
    }

    /// Writes `second` as `wall_second` once that second has passed.
    fn second(&mut self, second: &StatedSecond<'_>, wall_second: u64) -> Result<(), Ended> {
        if wall_second <= self.skip_through {
            return Ok(());
        }
        self.wait(wall_second.strict_add(1))?;

        // A start's first second begins a run of its own, whatever the text says of it.
        let statement = match self.wall_second_last {
            None => "second",
            Some(_) if self.run_owed => {
                self.writing.state("run")?;
                "second"
            }
            Some(_) => second.statement,
        };
        self.run_owed = false;
        self.writing.state(&format!("{statement} {wall_second}"))?;
        for line in &second.lines {
            self.writing.state(line)?;
        }
        self.writing.second_end()?;
        self.count(wall_second, statement == "miss");
        // The app hears of the seconds that pass, and not of each one made before it started.
        if now()?.as_secs() <= wall_second.strict_add(1) {
            let mut buffer = [0; LINE_BYTES_MAX];
            tell(self.progress.encode(&mut buffer))?;
            tell(Readings::of(self.writing.written()).encode(&mut buffer))?;
            tell(Cores::of(self.writing.written()).encode(&mut buffer))?;
            let programs = self.writing.programs();
            for apps in Apps::of(self.writing.written(), &programs, &mut self.work) {
                tell(apps.encode(&mut buffer))?;
            }
        }
        Ok(())
    }

    /// Counts the second `wall_second`, the recording's last, in what the app hears.
    fn count(&mut self, wall_second: u64, missed: bool) {
        let last = self.wall_second_last.replace(wall_second);
        let ticks = last.map_or(1, |last| wall_second.saturating_sub(last));
        let progress = &mut self.progress;
        progress.sampled = progress.sampled.strict_add(ticks);
        progress.appended = progress.sampled;
        progress.durable = progress.sampled;
        progress.reason = Reason::Recording;
        if missed {
            progress.lost_ticks = progress.lost_ticks.strict_add(ticks.saturating_sub(1));
        }
    }

    /// Goes on with the readings of `last` until the input ends.
    fn repeat(&mut self, last: &StatedSecond<'_>) -> Result<(), Ended> {
        let steady = StatedSecond {
            statement: "second",
            wall_second: last.wall_second,
            lines: last.lines.clone(),
            now: false,
        };
        let from = self.wall_second_last.unwrap_or(self.skip_through);
        for later in 1..=REPEATS_MAX {
            self.second(&steady, from.strict_add(later))?;
        }
        Err("the play is a week long".to_owned().into())
    }

    /// Waits until `wall_second` begins, or for the input's end where that comes first.
    fn wait(&self, wall_second: u64) -> Result<(), Ended> {
        let left = Duration::from_secs(wall_second).saturating_sub(now()?);
        match self.input.recv_timeout(left) {
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Ok(()) | Err(RecvTimeoutError::Disconnected) => Err(Ended::Input),
        }
    }
}

fn now() -> Result<Duration, String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_err(|error| error.to_string())
}

/// Writes `line` on the pipe the app reads.
fn tell(line: &str) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{line}")
        .and_then(|()| output.flush())
        .map_err(|error| format!("telling the app: {error}"))
}

/// What hears the end of the standard input, which the app holds open for as long as it runs.
fn input_ends() -> Result<Receiver<()>, String> {
    let (ended, ends) = channel();
    std::thread::Builder::new()
        .name("input".to_owned())
        .spawn(move || {
            let read = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            if let Err(error) = read {
                eprintln!("recording_play: reading the input: {error}");
            }
            // The receiver hears that this end has gone.
            drop(ended);
        })
        .map_err(|error| error.to_string())?;
    Ok(ends)
}

fn readings(path: &std::path::Path) -> Result<String, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let bytes_max = u64::try_from(TEXT_BYTES_MAX).map_err(|error| error.to_string())?;
    let file = std::fs::File::open(path).map_err(failed)?;
    if file.metadata().map_err(failed)?.len() > bytes_max {
        return Err(format!("{} is over {TEXT_BYTES_MAX} bytes", path.display()));
    }
    let mut text = String::new();
    file.take(bytes_max)
        .read_to_string(&mut text)
        .map_err(failed)?;
    Ok(text)
}

fn options(arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<Options, String> {
    let (mut readings, mut began, mut files) = (None, None, None);
    let mut until_input_ends = false;
    let mut arguments = arguments;
    for _flag in 0..ARGUMENTS_MAX {
        let Some(flag) = arguments.next() else {
            break;
        };
        if flag == "--until-input-ends" {
            until_input_ends = true;
            continue;
        }
        let value = arguments.next().ok_or(USAGE)?;
        match flag.to_str() {
            Some("--readings") => readings = Some(PathBuf::from(value)),
            Some("--files") => files = Some(PathBuf::from(value)),
            Some("--began") => began = value.to_str().and_then(|began| began.parse().ok()),
            _ => return Err(USAGE.into()),
        }
    }

    match (readings, began, files) {
        (Some(readings), Some(began), Some(files)) if until_input_ends => Ok(Options {
            readings,
            began,
            files,
        }),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Step, offset, steps};

    #[test]
    fn steps_keep_each_second_with_its_readings_and_what_stands_between() {
        // Goal: the play does what the text states, in its order.
        // Method: read a text of every statement and compare the steps.
        let text = "cpus 1 1\n# Before.\nsecond 5\nreading memory_pressure 1\npause a full disk\n\
                    now\nmiss 9\nprocess 7 a\nusage user_ns 1\nstop\nrun\nsecond 10\n";

        let steps = steps(text).unwrap();

        assert_eq!(steps.len(), 7);
        assert_eq!(steps[0], Step::Setting("cpus 1 1"));
        assert_eq!(
            steps[1].second().unwrap().lines,
            ["reading memory_pressure 1"]
        );
        assert_eq!(steps[2], Step::Pause("a full disk"));
        let missed = steps[3].second().unwrap();
        assert_eq!((missed.statement, missed.wall_second), ("miss", 9));
        assert_eq!(missed.lines, ["process 7 a", "usage user_ns 1"]);
        assert!(missed.now);
        assert_eq!(steps[4], Step::Stop(""));
        assert_eq!(steps[5], Step::Setting("run"));
        assert!(!steps[6].second().unwrap().now);
    }

    #[test]
    fn offset_puts_the_second_marked_now_at_the_play_s_beginning() {
        // Goal: a text states a past and a present, whichever year its seconds name.
        // Method: read what two texts' seconds are moved by, one that marks its present and one
        // that does not.
        let marked = steps("second 5\nnow\nsecond 6\n").unwrap();
        let unmarked = steps("second 5\nsecond 6\n").unwrap();

        assert_eq!(offset(&marked, 106), Ok(100));
        assert_eq!(offset(&unmarked, 3), Ok(-2));
    }

    #[test]
    fn steps_refuse_a_text_that_states_no_second() {
        // Goal: a play that could show nothing says so rather than wait.
        // Method: read a text of one setting, and one whose reading belongs to no second.
        assert_eq!(steps("cpus 1 1"), Err("the text states no second".into()));
        assert_eq!(
            steps("usage user_ns 1"),
            Err("usage comes before any second".into())
        );
    }
}
