//! A recording written from text that states its readings, so a check of what a window draws
//! from the recording can name the reading it expects.
//!
//! Each line of the text is one statement, its words apart by spaces. An empty line states
//! nothing, and neither does a line that starts with `#`.
//!
//! - `cpus SUPER PERFORMANCE`: the logical CPUs of the chip's two performance levels, which the
//!   facts of each run that begins after it name. Without it a run's facts name no level.
//! - `memory BYTES`: the memory the Mac has, which the facts of each run that begins after it name.
//!   Without it a run's facts name none.
//! - `run`: the seconds after it are another run's, as after a collector restart. The first
//!   second begins the first run without it.
//! - `second WALL_SECOND`: begins a second. A run's seconds follow one another a second apart,
//!   and its first second gives no rate, since no second before it gives a counter's change.
//! - `wake WALL_SECOND`: the first reading after sleeping through at least one second.
//!   The schedule and continuous clock advance through sleep. The awake clock advances one
//!   second and rates resume on the next consecutive tick.
//! - `miss WALL_SECOND`: the first reading after the collector missed at least one tick while the
//!   Mac was awake. Every clock advances through the ticks missed, and rates resume on the next
//!   consecutive tick.
//! - `reading NAME[.INSTANCE] VALUE`: a whole-Mac reading of the second, by its name in
//!   `machine::MACHINE_READINGS`, of instance 0 where the statement names none. A counter's value
//!   is its change in the second. A reading the second does not state is missing from it.
//! - `process PID EXECUTABLE [APP_PATH]`: a process the second read. The path of its App's
//!   bundle is the rest of the line, so it may hold spaces, and a process with none groups by
//!   its executable's name.
//! - `started EXECUTABLE [APP_PATH]`: the program that started the process stated last, named as
//!   `process` names one. A process without it has none the recording knows.
//! - `usage NAME VALUE`: a reading of the process stated last, by its name in
//!   `second::PROCESS_READING_NAMES`. A counter's value is its change in the second. A reading
//!   the process does not state reads zero.
//!
//! The text states no coalition, no fork, exec or exit, and no label of an
//! instance, so an interface has no name and a frequency state no clock.
use std::path::Path;

use model::programs::Program;

use crate::bounds::{FACTS_BYTES_MAX, MACHINE_SERIES_MAX, NAME_BYTES_MAX, SECOND_PROCESSES_MAX};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::facts::{Facts, Level, facts_encode};
use crate::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use crate::machine::{Kind, MACHINE_READINGS, MachineReading};
use crate::names::WALL_DAY_END;
use crate::open_file::Programs;
use crate::second::{
    Attribution, MachineValue, PROCESS_READING_NAMES, PROCESS_READINGS, PROGRAM_UNREAD,
    ProcessIdentity, Second, SecondProcess, Series, Tick, Usage,
};

#[cfg(test)]
mod tests;

/// The most bytes of text one recording is written from.
pub const TEXT_BYTES_MAX: usize = 64 << 20;

const SECOND_NS: u64 = 1_000_000_000;
const DAY_SECONDS: u64 = 86_400;
/// The most whole-Mac readings and processes one second states, and the most programs and runs
/// one text does, each far past what a check states and within what a file holds.
const READINGS_MAX: usize = 4_096;
const PROCESSES_MAX: usize = 1_024;
const PROGRAMS_MAX: usize = 1_024;
const RUNS_MAX: u8 = 255;
/// What a session's number is multiplied by to number its runs.
const RUNS: u128 = 1 << 8;

const _: () = assert!(READINGS_MAX <= MACHINE_SERIES_MAX);
const _: () = assert!(PROCESSES_MAX <= SECOND_PROCESSES_MAX);
const _: () = assert!(PROCESS_READINGS < 32);

/// Writes the recording `text` states to `output`, a folder that does not exist yet, and answers
/// the seconds it wrote. Where it refuses the text it leaves no folder.
pub fn write(text: &str, output: &Path) -> Result<u64, String> {
    if text.len() > TEXT_BYTES_MAX {
        return Err(format!("the text is over {TEXT_BYTES_MAX} bytes"));
    }
    match output.try_exists() {
        Ok(false) => {}
        Ok(true) => return Err(format!("{} exists already", output.display())),
        Err(error) => return Err(format!("{}: {error}", output.display())),
    }

    let written = write_seconds(text, output);
    let Err(refusal) = written else {
        return written;
    };
    // The folder is this call's own, since it did not exist before, so nothing else is lost.
    match std::fs::remove_dir_all(output) {
        Ok(()) => Err(refusal),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(refusal),
        Err(error) => Err(format!(
            "{refusal}, and {} was not removed: {error}",
            output.display()
        )),
    }
}

/// Appends each second `text` states to a recording it makes at `output`.
fn write_seconds(text: &str, output: &Path) -> Result<u64, String> {
    let mut writing = Writing::open(output, WRITTEN)?;
    for (index, line) in text.lines().enumerate() {
        writing
            .state(line)
            .map_err(|refusal| format!("line {}: {refusal}", index.strict_add(1)))?;
    }
    writing.end()?;
    if writing.seconds == 0 {
        return Err("the text states no second".to_owned());
    }

    Ok(writing.seconds)
}

/// The session `write` names its runs under.
const WRITTEN: u128 = 1;

/// The recording a text is written to, and the second its statements fill.
pub struct Writing {
    recording: Recording,
    /// What tells this text's runs from those of any other text in the recording.
    session: u128,
    cpus: Option<[u32; 2]>,
    memory_bytes: Option<u64>,
    run: Option<RunWriting>,
    runs: u8,
    second: Second,
    /// Whether `second` holds a second the recording does not hold yet.
    stated: bool,
    /// A bit for each reading the process stated last has stated, none where the second has
    /// stated no process.
    usages_stated: Option<u32>,
    seconds: u64,
}

/// The run the seconds are appended to.
struct RunWriting {
    appender: Appender,
    /// Each program's executable name and the path of its App's bundle, at its number.
    programs: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    tick_next: u64,
    wall_second_last: Option<u64>,
}

/// How a second stands to the one before it in its run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Follows {
    /// A second apart.
    Next,
    /// Past a sleep, through which the awake clock stood still.
    Wake,
    /// Past ticks the collector missed.
    Miss,
}

impl Writing {
    /// Opens the recording at `output`, making it where none is there, for the statements to come.
    /// The runs they state are the ones of `session`, which no earlier text gave this recording.
    pub fn open(output: &Path, session: u128) -> Result<Self, String> {
        let recording = Recording::open(output)
            .map_err(|refusal| format!("{}: {refusal}", output.display()))?;
        Ok(Self {
            recording,
            session,
            cpus: None,
            memory_bytes: None,
            run: None,
            runs: 0,
            second: Second::new(),
            stated: false,
            usages_stated: None,
            seconds: 0,
        })
    }

    /// Appends the second stated last and closes its run.
    pub fn end(&mut self) -> Result<(), String> {
        self.second_end()?;
        self.run_end();
        Ok(())
    }

    /// Takes in the statement of `line`.
    pub fn state(&mut self, line: &str) -> Result<(), String> {
        let mut words = line.split_whitespace();
        let Some(statement) = words.next() else {
            return Ok(());
        };
        if statement.starts_with('#') {
            return Ok(());
        }

        match statement {
            "cpus" => {
                let cpus = [
                    number(&mut words, statement)?,
                    number(&mut words, statement)?,
                ];
                self.cpus = Some(cpus);
            }
            "memory" => self.memory_bytes = Some(number(&mut words, statement)?),
            "run" => {
                self.second_end()?;
                self.run_end();
            }
            "second" | "wake" | "miss" => {
                let wall_second = number(&mut words, statement)?;
                self.second_end()?;
                let follows = match statement {
                    "wake" => Follows::Wake,
                    "miss" => Follows::Miss,
                    _ => Follows::Next,
                };
                self.second_begin(wall_second, follows)?;
            }
            "reading" => {
                let series = self.state_series(&mut words, statement)?;
                self.state_reading(series, word(&mut words, statement)?)?;
            }
            "process" => {
                let pid = number(&mut words, statement)?;
                let executable = word(&mut words, statement)?;
                return self.state_process(pid, executable, rest(line, 3));
            }
            "started" => {
                let executable = word(&mut words, statement)?;
                return self.state_started(executable, rest(line, 2));
            }
            "usage" => {
                let name = word(&mut words, statement)?;
                self.state_usage(name, number(&mut words, statement)?)?;
            }
            _ => return Err(format!("unknown statement {statement:?}")),
        }

        match words.next() {
            None => Ok(()),
            Some(word) => Err(format!("{word:?} is past the statement's end")),
        }
    }

    /// The series the next of `words` names, and its reading, in the second being stated.
    fn state_series<'word>(
        &self,
        words: &mut impl Iterator<Item = &'word str>,
        statement: &str,
    ) -> Result<(&'static MachineReading, Series), String> {
        if !self.stated {
            return Err(format!("{statement} comes before any second"));
        }
        let named = word(words, statement)?;
        let (name, instance) = match named.rsplit_once('.') {
            Some((name, instance)) => (name, parsed(instance)?),
            None => (named, 0),
        };
        let reading = MACHINE_READINGS
            .iter()
            .find(|reading| reading.name == name)
            .ok_or_else(|| format!("no whole-Mac reading is named {name:?}"))?;
        if instance >= reading.instances {
            return Err(format!("{name} has no instance {instance}"));
        }

        let series = Series {
            reading: reading.code,
            instance,
        };
        Ok((reading, series))
    }

    fn state_reading(
        &mut self,
        (reading, series): (&MachineReading, Series),
        value: &str,
    ) -> Result<(), String> {
        let name = reading.name;
        if self
            .second
            .machine
            .iter()
            .any(|value| value.series == series)
        {
            let instance = series.instance;
            return Err(format!("{name}.{instance} is stated twice in this second"));
        }
        if self.second.machine.len() == READINGS_MAX {
            return Err(format!("a second states at most {READINGS_MAX} readings"));
        }

        let value = match reading.kind {
            Kind::Float => {
                let value: f64 = value
                    .parse()
                    .map_err(|_| format!("{value:?} is not a number"))?;
                if !value.is_finite() {
                    return Err(format!("{name} is not finite"));
                }
                value.to_bits().cast_signed()
            }
            Kind::Gauge => parsed(value)?,
            Kind::Counter => {
                let change: i64 = parsed(value)?;
                if change < 0 {
                    return Err(format!(
                        "{name} is a counter, whose change is never negative"
                    ));
                }
                change
            }
        };
        self.second.machine.push(MachineValue { series, value });
        Ok(())
    }

    fn state_process(&mut self, pid: i32, executable: &str, app_path: &str) -> Result<(), String> {
        if !self.stated {
            return Err("process comes before any second".to_owned());
        }
        let Some(run) = &mut self.run else {
            unreachable!("a second being stated has its run");
        };
        if pid < 1 {
            return Err(format!("{pid} is no pid"));
        }
        let processes = &self.second.processes;
        if processes.iter().any(|process| process.identity.pid == pid) {
            return Err(format!("process {pid} is stated twice in this second"));
        }
        if processes.len() == PROCESSES_MAX {
            return Err(format!("a second states at most {PROCESSES_MAX} processes"));
        }

        let program = run.program(executable, app_path)?;
        self.second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid,
                unique_id: u64::from(pid.cast_unsigned()),
                pid_version: 0,
                start_awake_ns: 0,
            },
            program,
            usage: Usage::read([0; PROCESS_READINGS]),
            attribution: Attribution::App,
        });
        self.second.starters.push(PROGRAM_UNREAD);
        self.usages_stated = Some(0);
        Ok(())
    }

    fn state_started(&mut self, executable: &str, app_path: &str) -> Result<(), String> {
        let (Some(run), Some(starter)) = (&mut self.run, self.second.starters.last_mut()) else {
            return Err("started comes before any process of this second".to_owned());
        };
        if *starter != PROGRAM_UNREAD {
            return Err("started is stated twice for this process".to_owned());
        }

        *starter = run.program(executable, app_path)?;
        Ok(())
    }

    fn state_usage(&mut self, name: &str, value: i64) -> Result<(), String> {
        let (Some(process), Some(stated)) =
            (self.second.processes.last_mut(), &mut self.usages_stated)
        else {
            return Err("usage comes before any process of this second".to_owned());
        };
        let reading = PROCESS_READING_NAMES
            .iter()
            .position(|&reading| reading == name)
            .ok_or_else(|| format!("no process reading is named {name:?}"))?;
        let bit = 1_u32 << reading;
        if *stated & bit != 0 {
            return Err(format!("{name} is stated twice for this process"));
        }
        if value < 0 {
            return Err(format!("{name} is never negative"));
        }

        *stated |= bit;
        process.usage.values[reading] = value;
        Ok(())
    }

    /// Begins the second at `wall_second`, the next of its run, beginning the run where the
    /// text has begun none.
    fn second_begin(&mut self, wall_second: u64, follows: Follows) -> Result<(), String> {
        if wall_second >= WALL_DAY_END * DAY_SECONDS {
            return Err(format!(
                "second {wall_second} is past the last day a file names"
            ));
        }
        if self.run.is_none() {
            self.run = Some(self.run_begin()?);
        }
        let Some(run) = &mut self.run else {
            unreachable!("the run was begun above");
        };
        let skipped = second_begin_skipped(run.wall_second_last, wall_second, follows)?;
        run.tick_next = run.tick_next.strict_add(skipped);
        let awake_seconds = match follows {
            Follows::Next | Follows::Wake => 1,
            Follows::Miss => skipped.strict_add(1),
        };
        let awake_ns = awake_seconds
            .checked_mul(SECOND_NS)
            .ok_or("run exceeds the awake clock")?;
        let awake_ns = match run.wall_second_last {
            Some(_) => self.second.tick.awake_ns.strict_add(awake_ns),
            None => awake_ns,
        };

        let wall_ns = wall_second
            .checked_mul(SECOND_NS)
            .ok_or("wall time exceeds the clock")?;
        let continuous_ns = run
            .tick_next
            .strict_add(1)
            .checked_mul(SECOND_NS)
            .ok_or("run exceeds the continuous clock")?;
        self.second.clear();
        self.second.tick = Tick {
            tick: run.tick_next,
            wall_ns,
            continuous_ns,
            awake_ns,
            elapsed_ns: (run.tick_next > 0 && follows == Follows::Next).then_some(SECOND_NS),
            sources: 0,
        };
        run.tick_next = run.tick_next.strict_add(1);
        run.wall_second_last = Some(wall_second);
        self.stated = true;
        self.usages_stated = None;
        Ok(())
    }

    /// Appends the second being stated, where there is one, to its run.
    pub fn second_end(&mut self) -> Result<(), String> {
        if !self.stated {
            return Ok(());
        }
        let Some(run) = &mut self.run else {
            unreachable!("a second being stated has its run");
        };

        self.second.machine.sort_by_key(|value| value.series);
        let programs = |number| program_of(&run.programs, number);
        let outcome = run.appender.append(&self.second, programs);
        if outcome != Outcome::Written {
            return Err(format!("a second was not written: {outcome:?}"));
        }

        self.stated = false;
        self.usages_stated = None;
        self.seconds = self.seconds.strict_add(1);
        Ok(())
    }

    /// The second written last, once `second_end` ended it.
    #[must_use]
    pub fn written(&self) -> &Second {
        assert!(!self.stated);
        &self.second
    }

    /// The programs that the second written last names.
    ///
    /// # Panics
    ///
    /// Before the first second.
    #[must_use]
    pub fn programs(&self) -> impl Programs + '_ {
        let Some(run) = &self.run else {
            unreachable!("a run wrote the second written last");
        };
        |number: u32| program_of(&run.programs, number)
    }

    /// A run of the chip the text states, numbered after the runs before it.
    fn run_begin(&mut self) -> Result<RunWriting, String> {
        if self.runs == RUNS_MAX {
            return Err(format!("a text states at most {RUNS_MAX} runs"));
        }
        self.runs = self.runs.strict_add(1);

        let facts = Facts {
            levels: self.cpus.map(|[super_cpus, performance_cpus]| {
                [
                    Level {
                        name: b"Super",
                        logical_cpus: super_cpus,
                    },
                    Level {
                        name: b"Performance",
                        logical_cpus: performance_cpus,
                    },
                ]
            }),
            memory_bytes: self.memory_bytes,
            ..Facts::default()
        };
        let mut encoded = [0; FACTS_BYTES_MAX];
        let length = facts_encode(&facts, &mut encoded)
            .map_err(|refusal| format!("the run's facts were refused: {refusal:?}"))?;
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: &encoded[..length],
        };
        let run = Run {
            identity: self
                .session
                .strict_mul(RUNS)
                .strict_add(u128::from(self.runs))
                .to_be_bytes(),
            boot: self.session,
            shared: Shared::new(),
        };
        let appender = Appender::new(&self.recording, run, &start)
            .map_err(|error| format!("the run was not begun: {error}"))?;

        Ok(RunWriting {
            appender,
            programs: Vec::new(),
            tick_next: 0,
            wall_second_last: None,
        })
    }

    /// Ends the run the seconds were appended to, where there is one.
    fn run_end(&mut self) {
        if let Some(mut run) = self.run.take() {
            run.appender.close();
        }
    }
}

impl RunWriting {
    /// The number of the program of `executable` in the App at `app_path`, none where the path
    /// is empty, which the run's dictionary takes in where it is new.
    fn program(&mut self, executable: &str, app_path: &str) -> Result<u32, String> {
        if executable.len() > NAME_BYTES_MAX || app_path.len() > NAME_BYTES_MAX {
            return Err(format!(
                "a name or a path is at most {NAME_BYTES_MAX} bytes"
            ));
        }
        let app_path = (!app_path.is_empty()).then(|| app_path.as_bytes().to_vec());
        let named = (executable.as_bytes().to_vec(), app_path);
        if let Some(index) = self.programs.iter().position(|program| *program == named) {
            return Ok(u32_from_usize(index));
        }
        if self.programs.len() == PROGRAMS_MAX {
            return Err(format!("a run states at most {PROGRAMS_MAX} programs"));
        }

        self.programs.push(named);
        Ok(u32_from_usize(self.programs.len().strict_sub(1)))
    }
}

/// The program of number `number` in a run's dictionary.
fn program_of(programs: &[(Vec<u8>, Option<Vec<u8>>)], number: u32) -> Program<'_> {
    let (executable_name, app_path) = &programs[usize_from_u32(number)];
    Program {
        executable_name,
        app_path: app_path.as_deref(),
    }
}

/// The ticks between the one of `last`, the second before in the run, and the one of `wall_second`.
fn second_begin_skipped(
    last: Option<u64>,
    wall_second: u64,
    follows: Follows,
) -> Result<u64, String> {
    let Some(last) = last else {
        return match follows {
            Follows::Next => Ok(0),
            Follows::Wake => Err("wake needs a previous second in this run".into()),
            Follows::Miss => Err("miss needs a previous second in this run".into()),
        };
    };
    let next = last.strict_add(1);
    match follows {
        Follows::Next if wall_second != next => Err(format!(
            "second {wall_second} does not follow second {last}; begin another run with run"
        )),
        Follows::Next => Ok(0),
        Follows::Wake if wall_second <= next => Err("wake must skip at least one second".into()),
        Follows::Miss if wall_second <= next => Err("miss must skip at least one second".into()),
        Follows::Wake | Follows::Miss => Ok(wall_second.strict_sub(next)),
    }
}

/// The next of `words`, which `statement` needs.
fn word<'word>(
    words: &mut impl Iterator<Item = &'word str>,
    statement: &str,
) -> Result<&'word str, String> {
    words
        .next()
        .ok_or_else(|| format!("{statement} needs a value"))
}

/// The next of `words` as a whole number, which `statement` needs.
fn number<'word, Number: std::str::FromStr>(
    words: &mut impl Iterator<Item = &'word str>,
    statement: &str,
) -> Result<Number, String> {
    parsed(word(words, statement)?)
}

fn parsed<Number: std::str::FromStr>(word: &str) -> Result<Number, String> {
    word.parse()
        .map_err(|_| format!("{word:?} is not a whole number"))
}

/// What `line` holds past its first `words` words, without the spaces around it.
fn rest(line: &str, words: usize) -> &str {
    let mut rest = line;
    for _word in 0..words {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest = &rest[end..];
    }
    rest.trim()
}
