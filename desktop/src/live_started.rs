//! What started a program, by who did the work it is known for, in words a person would use. The
//! recording names the App that started each process, and keeps that for a day at most.
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::level::level_for;
use recording_files::read::{
    By, OwnerProcess, Points, Question, RankedOwners, Reader, ReadingName,
};

use crate::live_dashboard::read_second_or_span;
use crate::live_projection::{
    AppKeyed, PROCESSES_MEASURE, app_name, files_spans_over, measure_index,
};

/// What the page says of a program from before the recording kept what started it.
const UNKNOWN: &str = "What started it is not known.";
/// The same on a line that names what started it.
const UNKNOWN_NAME: &str = "Not known";
/// What a program macOS started on its own is said to be started by.
const MACOS: &str = "macOS";
/// The core of macOS, which nothing started, and whose name stands for macOS where it started
/// another program.
const KERNEL: &str = "kernel_task";
/// The least part of a program's work, or of its processes, that is worth a name.
const SHARE_MIN: f64 = 0.01;
/// How many points a range is read in at least. The edges leave out less than one of them.
const POINTS: u32 = 568;

/// Whose start is asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Subject {
    App(AppKeyed),
    /// A program of the App, or of any App where that is none.
    Program {
        app: Option<AppKeyed>,
        executable: Vec<u8>,
    },
    Process {
        pid: i32,
        executable: Vec<u8>,
    },
}

/// When it is asked about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Time {
    Range(Range<u64>),
    /// One second, and the reading of it the page shows where it names one.
    Second(u64, Option<ReadingName>),
}

/// A question about what started a program, ranked by the work of `measure`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StartedAsked {
    pub(crate) subject: Subject,
    pub(crate) measure: usize,
    pub(crate) time: Time,
}

/// The Apps that started a program, the one whose processes did most of its work first.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Started {
    by: Vec<AppKeyed>,
    /// Whether the recording does not say what started some of it.
    unknown: bool,
}

/// Who started a program, as a person would name them.
struct Starters {
    names: Vec<String>,
    /// Whether the user opened it too, as an App that counts as started by itself.
    opened: bool,
}

impl Starters {
    /// The first two of them and how many others, none where nobody is named.
    fn words(&self) -> Option<String> {
        match self.names.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            [one, next] => Some(format!("{one} and {next}")),
            [one, next, rest @ ..] => {
                let others = if rest.len() == 1 { "other" } else { "others" };
                Some(format!("{one}, {next} and {} {others}", rest.len()))
            }
        }
    }
}

impl Subject {
    /// The App, program or process a page keys by `owner`, none for several together.
    pub(crate) fn of(owner: &AppKeyed) -> Option<Self> {
        if let Some(process) = OwnerProcess::of(owner.0, &owner.1) {
            return Some(Self::Process {
                pid: process.pid,
                executable: process.executable_name.to_vec(),
            });
        }
        (owner.0 != KeyKind::Ungrouped).then(|| Self::App(owner.clone()))
    }

    fn name(&self) -> String {
        match self {
            Self::App((kind, key)) => app_name(*kind, key),
            Self::Program { executable, .. } | Self::Process { executable, .. } => {
                app_name(KeyKind::Executable, executable)
            }
        }
    }

    /// Whether it is an App people open themselves, of which nobody asks what started it.
    fn is_opened(&self) -> bool {
        matches!(self, Self::App((KeyKind::Bundle, _)))
    }

    fn question(&self, by: By, measures: &[usize]) -> Question {
        let question = Question::new(by, measures);
        match self {
            Self::App(app) => question.of_app(app.clone()),
            Self::Program { app, executable } => {
                let question = question.running(executable);
                match app {
                    Some(app) => question.of_app(app.clone()),
                    None => question,
                }
            }
            Self::Process { pid, executable } => question.of_process(*pid).running(executable),
        }
    }
}

impl StartedAsked {
    /// Reads the answer from `recording`.
    pub(crate) fn read(&self, reader: &mut Reader, recording: &Path) -> Result<Started, ReadError> {
        let processes = measure_index(PROCESSES_MEASURE);
        let mut measures = vec![self.measure];
        measures.extend((self.measure != processes).then_some(processes));
        let all = self.subject.question(By::App, &measures);
        let started = self.subject.question(By::Starter, &measures);
        let points = Points::new(&[]).asking(all.clone());
        let mut points = points.asking(started.clone());
        let seconds = match &self.time {
            Time::Second(second, name) => {
                read_second_or_span(reader, recording, (*second, *name), &mut points)?;
                *second..second + 1
            }
            Time::Range(seconds) => {
                let level = level_for(seconds.end - seconds.start, POINTS);
                let spans = files_spans_over(level, seconds);
                reader.read_at(recording, spans.clone(), level, &mut points)?;
                spans
            }
        };

        let mut sums = Vec::with_capacity(measures.len());
        for measure in measures {
            let all = Sums::of(&points.ranked(&all, measure)?, measure == processes);
            let by = Sums::of(&points.ranked(&started, measure)?, measure == processes);
            sums.push((all, by));
        }
        Ok(Started::of(&sums, points.let_go_until(&seconds).is_some()))
    }
}

/// What owners read of one measure.
#[derive(Default)]
struct Sums {
    each: BTreeMap<AppKeyed, f64>,
    all: f64,
}

impl Sums {
    /// Those of `ranked`, or how many processes they had in each second where it `counts` those.
    fn of(ranked: &RankedOwners, counts: bool) -> Self {
        let mut sums = Self::default();
        for owner in ranked.ranked() {
            let reading = ranked.reading(owner);
            let read = if counts {
                let known = reading.known.unwrap_or(0).to_f64();
                known
                    .zip(reading.unknown.to_f64())
                    .map(|(known, unknown)| known + unknown)
            } else {
                reading.sum.to_f64()
            };
            let Some(read) = read else {
                unreachable!("every sum fits in a float");
            };
            sums.all += read;
            sums.each.insert((owner.kind, owner.key.clone()), read);
        }
        sums
    }
}

impl Started {
    /// The answer of `sums`, what the program read of each measure and what it read of those each
    /// App started, the measure that ranks them first. The recording may have `let_go` of some of
    /// the time.
    fn of(sums: &[(Sums, Sums)], let_go: bool) -> Self {
        let mut unknown = let_go;
        let mut shares = BTreeMap::<&AppKeyed, f64>::new();
        for (all, by) in sums {
            if all.all <= 0.0 {
                continue;
            }
            unknown |= by.all < all.all * (1.0 - SHARE_MIN);
            for (app, read) in &by.each {
                // One whose processes rested is told too, after those whose worked.
                let share = read / by.all.max(all.all);
                if share >= SHARE_MIN {
                    shares.entry(app).or_insert(share);
                }
            }
        }
        let work = |app: &&AppKeyed| {
            let of_app = sums.iter().find_map(|(_, by)| by.each.get(*app));
            of_app.copied().unwrap_or(0.0)
        };
        let mut by: Vec<&AppKeyed> = shares.into_keys().collect();
        by.sort_by(|left, right| work(right).total_cmp(&work(left)));
        Self {
            by: by.into_iter().cloned().collect(),
            unknown,
        }
    }

    /// What to say of `subject`, just named, none where the answer would tell nothing.
    pub(crate) fn sentence(&self, subject: &Subject) -> Option<String> {
        let starters = self.starters(subject)?;
        let Some(names) = starters.words() else {
            return self.asks(subject, &starters).then(|| UNKNOWN.into());
        };
        Some(if self.unknown || starters.opened {
            format!("{names} started some of it.")
        } else {
            format!("{names} started it.")
        })
    }

    /// Who started `subject`, for a line that says what the name on it means, none where the
    /// answer would tell nothing.
    pub(crate) fn names(&self, subject: &Subject) -> Option<String> {
        let starters = self.starters(subject)?;
        let names = starters.words();
        names.or_else(|| self.asks(subject, &starters).then(|| UNKNOWN_NAME.into()))
    }

    /// Whether a reader would ask who started `subject`, of which `starters` names nobody.
    fn asks(&self, subject: &Subject, starters: &Starters) -> bool {
        self.unknown && !starters.opened && !subject.is_opened()
    }

    /// Who started `subject`, none for the core of macOS, which nothing started.
    fn starters(&self, subject: &Subject) -> Option<Starters> {
        let own = subject.name();
        if own == KERNEL {
            return None;
        }
        let mut starters = Starters {
            names: Vec::with_capacity(self.by.len()),
            opened: false,
        };
        for (kind, key) in &self.by {
            let name = app_name(*kind, key);
            if name == own && *kind == KeyKind::Bundle {
                starters.opened = true;
                continue;
            }
            let name = if name == own || name == KERNEL {
                MACOS.into()
            } else {
                name
            };
            // An App in two folders has one name, and so has all that macOS started.
            if !starters.names.contains(&name) {
                starters.names.push(name);
            }
        }
        Some(starters)
    }
}

#[cfg(test)]
#[path = "live_started_tests.rs"]
mod tests;
