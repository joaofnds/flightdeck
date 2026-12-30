//! What a read asks of each file: its lines, and the owners it ranks.
use std::ops::Range;
use std::sync::Arc;

use super::Losses;
use crate::apps::KeyKind;
use crate::level::Level;
use crate::lines::Line;
use crate::machine::Kind;
use crate::summary::{MEASURES, MEASURES_ALL, Measure, measure};

/// What a read asks of each file: its lines, and its questions about owners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Asked<'a> {
    pub(super) lines: &'a [Line],
    pub(super) questions: &'a [Arc<Question>],
}

impl<'a> Asked<'a> {
    /// Each ranking the questions ask, in their order.
    pub(super) fn rankings(self) -> impl Iterator<Item = Ranking<'a>> {
        self.questions.iter().flat_map(Question::rankings)
    }

    /// The questions the files keep sums for, each with whose sums it asks.
    pub(super) fn saved(self) -> impl Iterator<Item = (&'a Arc<Question>, Owners<'a>)> {
        self.questions
            .iter()
            .filter_map(|question| Some((question, question.saved()?)))
    }

    /// Whether a read at `level` counts together the owners that did little, in the seconds of an
    /// open file as in those of a sealed one.
    pub(super) fn folds(self, level: Level) -> bool {
        level > Level::Second && self.questions.iter().any(|question| question.folds())
    }

    /// The questions only the rows of each second answer.
    pub(super) fn unsaved(self) -> impl Iterator<Item = &'a Arc<Question>> {
        self.questions
            .iter()
            .filter(|question| question.saved().is_none())
    }

    /// The rankings that lost something to `losses`, and what each lost. The recording names
    /// neither the App nor the pid of a refused process, so only a question about every process
    /// counts it.
    pub(super) fn lost(self, losses: &Losses) -> impl Iterator<Item = (Ranking<'a>, Losses)> {
        self.rankings().filter_map(move |ranking| {
            let question = ranking.question;
            let lost = if question.app.is_none() && question.counts_every_process() {
                *losses
            } else {
                Losses {
                    processes_refused: 0,
                    ..*losses
                }
            };
            lost.incomplete().then_some((ranking, lost))
        })
    }
}

/// The owners a read ranks, and the measures it ranks them under, each by its number in
/// `crate::summary::measure`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    measures: Vec<usize>,
    by: By,
    /// The key of the one App it asks about, none where it asks about every App.
    app: Option<(KeyKind, Vec<u8>)>,
    /// The key of the one App that must have started a process, none where it asks about those
    /// any App started.
    starter: Option<(KeyKind, Vec<u8>)>,
    /// The text, in lowercase, that the name of a process's executable or App must hold.
    name: Option<String>,
    /// The bytes of the executable's name a process must run.
    executable: Option<Vec<u8>>,
    pid: Option<i32>,
    apart: Apart,
    /// The wall seconds it asks about, none where it asks about all a file holds.
    seconds: Option<Range<u64>>,
}

/// The owners a question keeps apart. The others count together as one owner whose key is of kind
/// `KeyKind::Ungrouped`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Apart {
    Everyone,
    /// Those that read a share of what everyone did that a ranking could tell from none.
    Biggest,
    /// Those of these keys, which are in order.
    Named(Vec<(KeyKind, Vec<u8>)>),
}

/// What the owners a question ranks are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    App,
    /// Each executable name, which processes of several Apps may share.
    Executable,
    /// The App that started each process, for every program that ran. A process the recording says
    /// no starter of counts for none.
    Starter,
    /// Each App apart by the App that started it, so one answer tells what each started. What
    /// `Starter` counts for nobody this does too, and so a change across an exec, which belongs to
    /// neither of the two programs.
    Started,
    /// Each process, once for each program it ran. What macOS gives of the processes it refuses
    /// counts beside them for the executable's name it stands for.
    Process,
}

/// Whose saved sums answer a question: every App's, those of the process groups of the App whose
/// key it holds, or that App's alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owners<'a> {
    Apps,
    GroupsOf(&'a (KeyKind, Vec<u8>)),
    App(&'a (KeyKind, Vec<u8>)),
    /// Each program, from the sums of the process groups of every App that ran it.
    Programs,
}

impl Question {
    /// Ranks what `by` groups processes into under each of `measures`, over every App.
    ///
    /// # Panics
    ///
    /// Where `measures` names no measure, a measure twice, or a number no measure has.
    #[must_use]
    pub fn new(by: By, measures: &[usize]) -> Self {
        assert!(!measures.is_empty());
        for (index, measure) in measures.iter().enumerate() {
            assert!(*measure < MEASURES_ALL);
            assert!(!measures[..index].contains(measure));
        }
        Self {
            measures: measures.to_vec(),
            by,
            app: None,
            starter: None,
            name: None,
            executable: None,
            pid: None,
            apart: Apart::Everyone,
            seconds: None,
        }
    }

    /// The question about the App whose key is `app` alone.
    #[must_use]
    pub fn of_app(self, app: (KeyKind, Vec<u8>)) -> Self {
        Self {
            app: Some(app),
            ..self
        }
    }

    /// The question about the processes alone that the App whose key is `app` started, its own
    /// among them.
    #[must_use]
    pub fn started_by(self, app: (KeyKind, Vec<u8>)) -> Self {
        Self {
            starter: Some(app),
            ..self
        }
    }

    /// The question about the processes alone whose executable or App shows a name that holds
    /// `text` in any case, a bundle's name without its ".app".
    ///
    /// # Panics
    ///
    /// Where `text` is empty.
    #[must_use]
    pub fn named(self, text: &str) -> Self {
        assert!(!text.is_empty());
        Self {
            name: Some(text.to_lowercase()),
            ..self
        }
    }

    /// The question about the processes alone that ran the executable of name `name`, in whichever
    /// App.
    #[must_use]
    pub fn running(self, name: &[u8]) -> Self {
        Self {
            executable: Some(name.to_vec()),
            ..self
        }
    }

    /// The question about the processes of pid `pid` alone, one after another where macOS gave it
    /// to several.
    #[must_use]
    pub fn of_process(self, pid: i32) -> Self {
        Self {
            pid: Some(pid),
            ..self
        }
    }

    /// The question that keeps `owners` apart, and every other owner as one whose key is of kind
    /// `KeyKind::Ungrouped`, for a chart that draws no more. Over the spans of a long range an
    /// answer of every process passes what a read may keep. Where the files keep the sums that
    /// answer it, the others of a span longer than a second are in what everyone read alone, so a
    /// ranking leaves them out. The order of `owners` makes no other question, so a new one costs a
    /// reader no file it kept.
    #[must_use]
    pub fn apart(self, owners: &[(KeyKind, Vec<u8>)]) -> Self {
        let mut named = owners.to_vec();
        named.sort_unstable();
        Self {
            apart: Apart::Named(named),
            ..self
        }
    }

    /// The question that says who read most, for one who then keeps those `apart`. In a range of
    /// more than seconds, an owner's sum falls short by at most a 128th of what everyone read, and
    /// an owner that read less than that may count with the others. A program that several Apps ran
    /// reads as high as it did in one of them at least.
    #[must_use]
    pub fn biggest(self) -> Self {
        Self {
            apart: Apart::Biggest,
            ..self
        }
    }

    /// The question about wall seconds `seconds` alone, for a read of seconds, which otherwise
    /// keeps every second of each file it opens for the read after it. One busy minute runs more
    /// processes than a read may keep.
    ///
    /// # Panics
    ///
    /// Where `seconds` holds none.
    #[must_use]
    pub fn within(self, seconds: Range<u64>) -> Self {
        assert!(!seconds.is_empty());
        Self {
            seconds: Some(seconds),
            ..self
        }
    }

    /// Whether it asks about wall second `second`.
    pub(super) fn takes(&self, second: u64) -> bool {
        let seconds = self.seconds.as_ref();
        seconds.is_none_or(|seconds| seconds.contains(&second))
    }

    /// Whether it asks about every second a file holds.
    pub(super) fn takes_every_second(&self) -> bool {
        self.seconds.is_none()
    }

    pub(super) fn measures(&self) -> &[usize] {
        &self.measures
    }

    pub(super) fn by(&self) -> By {
        self.by
    }

    pub(super) fn app(&self) -> Option<&(KeyKind, Vec<u8>)> {
        self.app.as_ref()
    }

    pub(super) fn starter(&self) -> Option<&(KeyKind, Vec<u8>)> {
        self.starter.as_ref()
    }

    /// Whether what started a process decides which owner it counts for.
    pub(super) fn asks_starters(&self) -> bool {
        matches!(self.by, By::Starter | By::Started) || self.starter.is_some()
    }

    pub(super) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(super) fn executable(&self) -> Option<&[u8]> {
        self.executable.as_deref()
    }

    pub(super) fn pid(&self) -> Option<i32> {
        self.pid
    }

    /// Whether it adds the owner of key `key` to the others.
    pub(super) fn leaves_out(&self, key: &(KeyKind, Vec<u8>)) -> bool {
        matches!(&self.apart, Apart::Named(apart) if apart.binary_search(key).is_err())
    }

    /// Whether it and `other` keep the same owners apart.
    pub(super) fn keeps_alike(&self, other: &Self) -> bool {
        self.apart == other.apart
    }

    /// Whether the sums a file keeps answer both this and `other`, whomever each keeps apart and
    /// whichever measures it ranks them under. Which programs did little is decided under all the
    /// measures of a question together, so those answer no question of other measures.
    pub(super) fn shares_sums(&self, other: &Self) -> bool {
        let alike = !self.folds() || self.measures == other.measures;
        self.saved().is_some() && self.saved() == other.saved() && alike
    }

    /// Whether each row counts for the same owner in this as in `other`, whichever measures each
    /// ranks the owners under.
    pub(super) fn groups_alike(&self, other: &Self) -> bool {
        self == other || self.under(other.measures.clone()) == *other
    }

    /// The question that asks the same under `measures` alone.
    pub(super) fn under(&self, measures: Vec<usize>) -> Self {
        assert!(!measures.is_empty());
        Self {
            measures,
            ..self.clone()
        }
    }

    /// The question that asks of App `app` alone what this asks of it beside others. None where it
    /// is not one of every App that the sums a file keeps answer.
    pub(super) fn joined_by(&self, app: &(KeyKind, Vec<u8>)) -> Option<Self> {
        let every = self.saved() == Some(Owners::Apps);
        every.then(|| Self::new(self.by, &self.measures).of_app(app.clone()))
    }

    /// Whether it asks for the biggest owners alone.
    pub(super) fn ranks_biggest(&self) -> bool {
        self.apart == Apart::Biggest
    }

    /// Whether the rows that answer it count together the owners that did little.
    pub(super) fn folds(&self) -> bool {
        self.ranks_biggest() && matches!(self.saved(), None | Some(Owners::Programs))
    }

    /// Whether it ranks every owner of the processes it asks about, and asks about every process.
    pub(super) fn ranks_everyone(&self) -> bool {
        self.apart == Apart::Everyone && self.counts_every_process()
    }

    /// Whether it counts every process of the Apps it asks about.
    pub(super) fn counts_every_process(&self) -> bool {
        self.starter.is_none()
            && self.name.is_none()
            && self.executable.is_none()
            && self.pid.is_none()
    }

    /// Whether only the rows of single seconds answer it, which a recording keeps for a day under a
    /// longer retention period, since its hour and day files keep no sums of what it asks.
    #[must_use]
    pub fn asks_rows(&self) -> bool {
        self.saved().is_none()
    }

    /// Whether an owner it ranks adds up the sums of several Apps' process groups.
    pub(super) fn adds_programs_up(&self) -> bool {
        self.saved() == Some(Owners::Programs)
    }

    /// Whose saved sums answer it, none where a file keeps no sums of one of its measures, its
    /// owners or its seconds. Its measures then all come from the rows, since they take one pass
    /// together.
    pub(super) fn saved(&self) -> Option<Owners<'_>> {
        let measures = &self.measures;
        if !self.counts_every_process() || measures.iter().any(|&index| index >= MEASURES.len()) {
            return None;
        }
        if !self.takes_every_second() {
            return None;
        }
        match (self.by, &self.app) {
            (By::App, None) => Some(Owners::Apps),
            (By::App, Some(app)) => Some(Owners::App(app)),
            (By::Executable, Some(app)) => Some(Owners::GroupsOf(app)),
            // What two Apps read of one program adds up, but their highest readings may be of
            // different seconds, which only a ranking of the biggest may overlook.
            (By::Executable, None) if self.ranks_biggest() => Some(Owners::Programs),
            (By::Executable, None) | (By::Starter | By::Started | By::Process, _) => None,
        }
    }

    /// The ranking of each measure of `question`, in their order.
    pub(super) fn rankings(question: &Arc<Self>) -> impl Iterator<Item = Ranking<'_>> {
        question
            .measures
            .iter()
            .map(move |&measure| Ranking { question, measure })
    }

    /// The ranking of `question` under `measure`, none where it asks none.
    pub(super) fn ranking(question: &Arc<Self>, measure: usize) -> Option<Ranking<'_>> {
        Self::rankings(question).find(|ranking| ranking.measure == measure)
    }
}

/// A question's owners under one of its measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ranking<'a> {
    pub(super) question: &'a Arc<Question>,
    /// The number of the measure in `crate::summary::measure`.
    pub(super) measure: usize,
}

impl Ranking<'_> {
    pub(super) fn kind(self) -> Kind {
        self.measured().kind
    }

    pub(super) fn measured(self) -> &'static Measure {
        measure(self.measure)
    }
}
