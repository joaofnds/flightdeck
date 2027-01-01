//! Reads the lines a page shows from the recording's files (docs/recording-format.md, Which file
//! a reader takes).
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Weak};

use crate::ReadError;
use crate::apps::AppGrouping;
use crate::apps::KeyKind;
use crate::convert::usize_from_u32;
use crate::directory::{Directory, Listing};
use crate::facts::{Level as PerformanceLevel, facts_decode};
use crate::level::{Level, PLOT_PIXELS_MAX, level_for};
use crate::lifecycle::{DAY_DIRECTORIES_MAX, DAY_ENTRIES_MAX, OPEN_ENTRIES_MAX};
use crate::lines::{Line, Sample, SecondReadings, line_readings, line_reads_labels, line_sample};
use crate::machine::DisksScan;
use crate::names::{FileName, Name, WALL_DAY_END, date_name, day_of_date, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader, OpenTables};
use crate::period::Period;
use crate::retention::{Clock, RetentionPeriod, stamp_of};

mod apps;
mod between;
mod biggest;
mod decode_budget;
mod decoder;
mod evidence;
pub use between::Newest;
pub use evidence::Evidence;
pub(crate) use evidence::Losses;
pub mod incident;
mod name_sources;
mod onward;
mod open_cache;
mod plan;
mod question;
mod room;
mod seconds_kept;
mod summaries;
mod temperatures;
pub use temperatures::{Temperature, Temperatures};
mod threads;
pub use threads::{on_threads, on_threads_each};
mod told;
pub use told::ToldSecond;

use apps::{FileOwners, highs_of, row_owners_bytes, stretch_means_of};
pub use apps::{
    OwnerHigh, OwnerLine, OwnerPoints, OwnerProcess, OwnerReading, OwnerStarted, RankedOwner,
    RankedOwners, Stretch, StretchMeans,
};
use decoder::{FileDecoder, rows_owners};
pub use name_sources::{NameSources, PackedName};
pub use open_cache::OpenFilesDecoded;
use open_cache::{OpenDecoded, SharedBudget};
use plan::{Plan, Runs};
use question::{Asked, Ranking};
pub use question::{By, Question};
use room::Room;
use seconds_kept::KeptMinute;
use summaries::SpansRead;
use threads::{decoded_on_threads, read_threads};

#[cfg(test)]
mod alone_tests;
#[cfg(test)]
mod apart_tests;
#[cfg(test)]
mod apps_tests;
#[cfg(test)]
mod between_tests;
#[cfg(test)]
mod coalitions_tests;
#[cfg(test)]
mod decoder_tests;
#[cfg(test)]
mod gaps_tests;
#[cfg(test)]
mod groups_tests;
#[cfg(test)]
mod highs_tests;
#[cfg(test)]
mod hours_tests;
#[cfg(test)]
mod kept_tests;
#[cfg(test)]
mod let_go_tests;
#[cfg(test)]
mod levels_tests;
#[cfg(test)]
mod newest_tests;
#[cfg(test)]
mod onward_tests;
#[cfg(test)]
mod refusals_tests;
#[cfg(test)]
mod retention_tests;
#[cfg(test)]
mod rows_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod told_tests;
#[cfg(test)]
mod unread_tests;

const SECOND_NS: u64 = 1_000_000_000;
const MINUTE_SECONDS: u64 = 60;
/// One hour of Overview on the 1,000-process fixture fits in this payload.
/// The listings of a day directory a read makes at most. A file gone when the reader opens it
/// was sealed, rebuilt or deleted after the listing, and the next listing finds what replaced it
/// (docs/recording-format.md, Which file a reader takes).
const DAY_LISTINGS: usize = 3;

/// The points of a chart's lines, oldest first: at the second level, each reading, and at a
/// level of summaries, each span the files hold a reading of.
#[derive(Clone)]
pub struct Points {
    /// The inclusive cutoff used to decode these points. Until it passes the first
    /// retained tick, advancing it changes nothing in the cached file.
    kept_from: u64,
    first_stamp: u64,
    lines: Vec<Line>,
    /// The place in `lines` of each line, by line, since a chart asks for one at every point.
    line_places: Vec<(Line, usize)>,
    level: Level,
    /// Where each reading stands, at the second level.
    places: Vec<Place>,
    /// A scan describes one tick. Never carry its status across a summary span.
    disk_scans: Vec<Option<(DisksScan, bool)>>,
    /// Only readers inspecting individual sensors need these columns.
    temperatures: Option<Vec<Option<Arc<Temperatures>>>>,
    /// The points at a level of summaries, none at the second level.
    spans: Option<SpansRead>,
    /// Each reading's value of each line, reading by reading, in the order of `lines`, at the
    /// second level.
    values: Vec<Option<Sample>>,
    /// What is behind each of `values`.
    evidence: Vec<Evidence>,
    /// The facts of the newest file the read took a point from, and that file's minute, run and
    /// part.
    facts: Option<(Minute, FileFacts)>,
    /// A preview of an older run may need its own boot time and CPU levels.
    different_facts: bool,
    /// Order merged seconds by the readings themselves. Run IDs need not increase over time.
    newest_reading: Option<ReadingName>,
    /// The seconds of each line that a file holds and the read could not take, since the file's
    /// bytes failed their checks.
    gaps: Vec<Gap>,
    incomplete: bool,
    /// The wall minutes the read needed the seconds or the rows of, which no file holds any more,
    /// while an hour file holds their spans.
    let_go: BTreeSet<u64>,
    /// The owners the points rank, each question once.
    questions: Vec<Arc<Question>>,
    /// The owners each question asks of each file the read took, over the file's own points.
    owners: Vec<Arc<FileOwners>>,
    owners_let_go: bool,
    /// The wall seconds the read took, of which the owners' points count.
    seconds: Range<u64>,
}

/// Wall seconds `seconds` of `line`, which a file holds and whose bytes failed their checks, so
/// a chart draws them as a gap and a hold of one of them shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gap {
    pub line: Line,
    pub seconds: Range<u64>,
}

/// What a file's facts tell a page of the Mac that recorded it, each fact none where the facts
/// name none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFacts {
    pub model: Option<String>,
    pub chip: Option<String>,
    pub architecture: Option<String>,
    pub cpu_cores: Option<u32>,
    pub gpu_cores: Option<u32>,
    pub memory_bytes: Option<u64>,
    /// The chip's two performance levels, the fastest first.
    pub levels: Option<[NamedLevel; 2]>,
    /// The wall clock when the Mac booted, in nanoseconds.
    pub boot_wall_ns: Option<u64>,
}

/// One performance level of the chip, as a file's facts name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedLevel {
    pub name: String,
    pub logical_cpus: u32,
}

/// Where a reading stands: its wall clock, the boot its run read in, and the run, part and tick
/// that name it (docs/recording-format.md, Two ticks in one wall second).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub wall_ns: u64,
    pub boot: u128,
    pub run: [u8; 16],
    pub part: u32,
    pub tick: u64,
}

impl Place {
    /// The name of the reading that stands here.
    #[must_use]
    pub fn name(&self) -> ReadingName {
        ReadingName {
            wall_second: self.wall_ns / SECOND_NS, // floors to the second it was taken in
            run: self.run,
            part: self.part,
            tick: self.tick,
        }
    }
}

/// What names a reading across files: its wall second, then the run, part and tick that read
/// it, the order in which readings sort and ties break (docs/recording-format.md, Two ticks in
/// one wall second).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadingName {
    pub wall_second: u64,
    pub run: [u8; 16],
    pub part: u32,
    pub tick: u64,
}

/// A span's highest reading of a line and the name of the reading that read it.
pub type High = crate::summary::High<ReadingName>;

impl Points {
    #[must_use]
    pub fn new(lines: &[Line]) -> Self {
        Self {
            kept_from: 0,
            first_stamp: u64::MAX,
            lines: lines.to_vec(),
            line_places: line_places(lines),
            level: Level::Second,
            places: Vec::new(),
            disk_scans: Vec::new(),
            temperatures: None,
            spans: None,
            values: Vec::new(),
            evidence: Vec::new(),
            facts: None,
            different_facts: false,
            newest_reading: None,
            gaps: Vec::new(),
            incomplete: false,
            let_go: BTreeSet::new(),
            questions: Vec::new(),
            owners: Vec::new(),
            owners_let_go: false,
            seconds: 0..0,
        }
    }

    /// The points of `lines` that rank the Apps under each of `app_measures`, measures of
    /// `crate::summary::MEASURES`, too, for a page that draws charts by App.
    ///
    /// # Panics
    ///
    /// Where `app_measures` names no measure, a measure twice, or a number no measure has.
    #[must_use]
    pub fn with_apps(lines: &[Line], app_measures: &[usize]) -> Self {
        Self::new(lines).asking(Question::new(By::App, app_measures))
    }

    /// The points of `lines` that read the App whose key is `app` alone under each of `measures`,
    /// measures of `crate::summary::MEASURES`, too, for the Apps page's charts of the chosen App's
    /// totals, which read no other App.
    ///
    /// # Panics
    ///
    /// Where `measures` names no measure, a measure twice, or a number no measure has.
    #[must_use]
    pub fn with_app_alone(lines: &[Line], app: (KeyKind, Vec<u8>), measures: &[usize]) -> Self {
        Self::new(lines).asking(Question::new(By::App, measures).of_app(app))
    }

    /// These points ranking the process groups of the App whose key is `app` under each of
    /// `measures`, measures of `crate::summary::MEASURES`, too, for the Apps page's charts of the
    /// App by process.
    ///
    /// # Panics
    ///
    /// Where `measures` names no measure, a measure twice, or a number no measure has.
    #[must_use]
    pub fn with_groups(self, app: (KeyKind, Vec<u8>), measures: &[usize]) -> Self {
        self.asking(Question::new(By::Executable, measures).of_app(app))
    }

    /// These points asking `question` too, answered by `ranked`.
    ///
    /// # Panics
    ///
    /// Where the points ask `question` already.
    #[must_use]
    pub fn asking(mut self, question: Question) -> Self {
        assert!(!self.asks(&question));
        self.questions.push(Arc::new(question));
        self
    }

    /// Takes each question `held` holds too from it. Questions of one allocation compare at once,
    /// where two of their own compare each App they keep apart, for every measure of every file.
    fn questions_share(&mut self, held: &[Arc<Question>]) {
        for question in &mut self.questions {
            if let Some(same) = held.iter().find(|held| *held == question) {
                *question = Arc::clone(same);
            }
        }
    }

    /// Whether the points were made to ask `question`.
    #[must_use]
    pub fn asks(&self, question: &Question) -> bool {
        self.questions.iter().any(|asked| **asked == *question)
    }

    /// The owners `question` groups processes into, of the seconds the read took, ranked under
    /// `measure`.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`.
    pub fn ranked(&self, question: &Question, measure: usize) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.ranking(question, measure),
            self.owners_held(),
            &self.seconds,
        )
    }

    /// The owners `question` groups processes into, of wall seconds `seconds`, of those the read
    /// took, ranked under `measure`.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`.
    pub fn ranked_in(
        &self,
        question: &Question,
        measure: usize,
        seconds: Range<u64>,
    ) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.ranking(question, measure),
            self.owners_held(),
            &self.read_in(seconds),
        )
    }

    /// The owners `question` groups processes into, of the reading `name` names, of those the read
    /// took, ranked under `measure`. Only that tick counts, even when the clock repeats a second.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`, or it asks nothing about
    /// the second of `name`.
    pub fn ranked_of(
        &self,
        question: &Question,
        measure: usize,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        self.ranked_at(self.ranking(question, measure), name)
    }

    /// The owners of the reading `name` names under `ranking`.
    fn ranked_at(
        &self,
        ranking: Ranking<'_>,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        assert!(ranking.question.takes(name.wall_second));
        let files = self.owners_held().iter().filter(|file| file.read(&name));
        let second = self.read_in(name.wall_second..name.wall_second.strict_add(1));
        RankedOwners::at(ranking, files, &name, &second)
    }

    /// The points under `measure` of the owners `drawn` among those `question` groups processes
    /// into, in the order of the chart's lines, and of the others together, over the seconds the
    /// read took, at its level.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`, or `drawn` names an owner
    /// twice.
    pub fn owner_points(
        &self,
        question: &Question,
        measure: usize,
        drawn: &[(KeyKind, Vec<u8>)],
    ) -> Result<OwnerPoints, ReadError> {
        self.points_of(self.ranking(question, measure), drawn)
    }

    /// The points of the owners `drawn` and of the others together under `ranking`.
    fn points_of(
        &self,
        ranking: Ranking<'_>,
        drawn: &[(KeyKind, Vec<u8>)],
    ) -> Result<OwnerPoints, ReadError> {
        OwnerPoints::of(
            (ranking, self.level),
            drawn,
            self.owners_held(),
            &self.seconds,
        )
    }

    /// The most each owner `question` groups processes into read under `measure` over one of the
    /// stretches of `stretch_seconds` the wall clock splits wall seconds `seconds` into, on average
    /// of the seconds the files hold of it, as one point of a chart draws. A span longer than a
    /// stretch counts as if the owner had read all of it within one, so an owner may have read less
    /// than this in any of its stretches, and never more.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`, or `stretch_seconds` is
    /// zero.
    pub fn stretch_means_in(
        &self,
        question: &Question,
        measure: usize,
        (seconds, stretch_seconds): (Range<u64>, u64),
    ) -> Result<StretchMeans, ReadError> {
        stretch_means_of(
            self.ranking(question, measure),
            self.owners_held(),
            (&self.read_in(seconds), stretch_seconds),
        )
    }

    /// What each of `owners`, of those `question` groups processes into, read under `measure` in
    /// the highest second of wall seconds `seconds`, of those the read took, none for one no second
    /// read. None for any where the question adds up what several Apps read of one program from
    /// their sums, since the highest of each may be of another second.
    ///
    /// # Panics
    ///
    /// Where the points were not made to ask `question` under `measure`.
    pub fn highs_in(
        &self,
        question: &Question,
        measure: usize,
        owners: &[(KeyKind, Vec<u8>)],
        seconds: Range<u64>,
    ) -> Result<Vec<Option<OwnerHigh>>, ReadError> {
        let ranking = self.ranking(question, measure);
        if question.adds_programs_up() {
            return Ok(vec![None; owners.len()]);
        }
        highs_of(ranking, owners, self.owners_held(), &self.read_in(seconds))
    }

    /// The ranking of `question` under `measure`.
    fn ranking(&self, question: &Question, measure: usize) -> Ranking<'_> {
        let ranking = self
            .questions
            .iter()
            .find(|asked| asked.as_ref() == question)
            .and_then(|asked| Question::ranking(asked, measure));
        let Some(ranking) = ranking else {
            panic!("the points do not ask {question:?} under measure {measure}");
        };
        ranking
    }

    /// The Apps of the seconds the read took, ranked under `measure`.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank the Apps under `measure`.
    pub fn ranked_apps(&self, measure: usize) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.apps_ranking(measure),
            self.owners_held(),
            &self.seconds,
        )
    }

    /// The process groups of the App the points were made to rank the groups of, of the seconds
    /// the read took, ranked under `measure`.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank an App's groups under `measure`.
    pub fn ranked_groups(&self, measure: usize) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.groups_ranking(measure),
            self.owners_held(),
            &self.seconds,
        )
    }

    /// The process groups of the App the points were made to rank the groups of, of wall seconds
    /// `seconds`, of those the read took, ranked under `measure`, such as the groups of a point
    /// of a chart.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank an App's groups under `measure`.
    pub fn ranked_groups_in(
        &self,
        measure: usize,
        seconds: Range<u64>,
    ) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.groups_ranking(measure),
            self.owners_held(),
            &self.read_in(seconds),
        )
    }

    /// The process groups of the App the points were made to rank the groups of, of the reading
    /// `name` names, of those the read took, ranked under `measure`, such as the groups of the
    /// reading a page holds. Only that tick counts, even when the clock repeats a second.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank an App's groups under `measure`.
    pub fn ranked_groups_of(
        &self,
        measure: usize,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        self.ranked_at(self.groups_ranking(measure), name)
    }

    /// The ranking of an App's process groups under `measure`.
    fn groups_ranking(&self, measure: usize) -> Ranking<'_> {
        let ranking = self
            .question(By::Executable)
            .and_then(|question| Question::ranking(question, measure));
        let Some(ranking) = ranking else {
            panic!("the points rank no App's groups under measure {measure}");
        };
        ranking
    }

    /// Points without a reading that ask of the Mac and of owners what these ask, to count other
    /// seconds beside these.
    #[must_use]
    pub fn asking_alike(&self) -> Self {
        let mut points = Self::new(&self.lines);
        points.questions.clone_from(&self.questions);
        points
    }

    /// The question that ranks owners of kind `by`, none where the points ask none.
    #[must_use]
    pub fn question(&self, by: By) -> Option<&Arc<Question>> {
        self.questions
            .iter()
            .find(|question| question.by() == by && question.ranks_everyone())
    }

    /// The Apps of wall seconds `seconds`, of those the read took, ranked under `measure`, such
    /// as the Apps of a point of a chart.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank the Apps under `measure`.
    pub fn ranked_apps_in(
        &self,
        measure: usize,
        seconds: Range<u64>,
    ) -> Result<RankedOwners, ReadError> {
        RankedOwners::of(
            self.apps_ranking(measure),
            self.owners_held(),
            &self.read_in(seconds),
        )
    }

    /// The Apps of the reading `name` names, of those the read took, ranked under `measure`, such
    /// as the Apps of the reading a page holds. Only that tick counts, even when the clock repeats
    /// a second.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank the Apps under `measure`.
    pub fn ranked_apps_of(
        &self,
        measure: usize,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        self.ranked_at(self.apps_ranking(measure), name)
    }

    /// What each of the Apps `owners` read under `measure` in the highest second of wall seconds
    /// `seconds`, of those the read took, none for one no second read.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank the Apps under `measure`.
    pub fn app_highs_in(
        &self,
        measure: usize,
        owners: &[(KeyKind, Vec<u8>)],
        seconds: Range<u64>,
    ) -> Result<Vec<Option<OwnerHigh>>, ReadError> {
        let ranking = self.apps_ranking(measure);
        highs_of(ranking, owners, self.owners_held(), &self.read_in(seconds))
    }

    /// The points under `measure` of the Apps `drawn`, in the order of the chart's lines, and of
    /// the others together, over the seconds the read took, at its level.
    ///
    /// # Panics
    ///
    /// Where the points were not made to rank the Apps under `measure`, or `drawn` names an App
    /// twice.
    pub fn app_points(
        &self,
        measure: usize,
        drawn: &[(KeyKind, Vec<u8>)],
    ) -> Result<OwnerPoints, ReadError> {
        self.points_of(self.apps_ranking(measure), drawn)
    }

    /// The measures of `crate::summary::MEASURES` the points rank the Apps under, none where they
    /// rank none.
    #[must_use]
    pub fn app_measures(&self) -> &[usize] {
        self.measures(By::App)
    }

    /// The key of the App whose process groups the points rank, none where they rank none.
    #[must_use]
    pub fn grouped_app(&self) -> Option<&(KeyKind, Vec<u8>)> {
        self.question(By::Executable)?.app()
    }

    /// The measures of `crate::summary::MEASURES` the points rank an App's process groups under,
    /// none where they rank none.
    #[must_use]
    pub fn group_measures(&self) -> &[usize] {
        self.measures(By::Executable)
    }

    fn measures(&self, by: By) -> &[usize] {
        self.question(by)
            .map_or(&[], |question| question.measures())
    }

    /// The wall seconds of `seconds` the read took, none where the read took none of them.
    fn read_in(&self, seconds: Range<u64>) -> Range<u64> {
        assert!(seconds.start <= seconds.end);
        let start = seconds.start.max(self.seconds.start);
        let end = seconds.end.min(self.seconds.end);
        if start >= end {
            return start..start;
        }
        let plan = Plan::new(&(start..end), self.level, self.kept_from);
        plan.seconds().clone()
    }

    /// The ranking of the Apps, or of one App alone, under `measure`.
    fn apps_ranking(&self, measure: usize) -> Ranking<'_> {
        let ranking = self
            .question(By::App)
            .and_then(|question| Question::ranking(question, measure));
        let Some(ranking) = ranking else {
            panic!("the points rank no Apps under measure {measure}");
        };
        ranking
    }

    /// Lets go of every owner the points rank, whose rows are most of what a read of Apps holds.
    /// The points rank nobody from then on, until a read fills them again.
    pub fn let_owners_go(&mut self) {
        self.owners = Vec::new();
        self.owners_let_go = true;
    }

    /// Whether the points still rank the owners their read took.
    #[must_use]
    pub fn holds_owners(&self) -> bool {
        !self.owners_let_go
    }

    /// The owners each question asks of each file, whose rows a ranking needs, since without them
    /// it would find that nobody ran.
    fn owners_held(&self) -> &[Arc<FileOwners>] {
        assert!(self.holds_owners(), "the points let their owners go");
        &self.owners
    }

    /// Keep the query and its room for another read, releasing every file it held.
    #[must_use]
    pub fn emptied(mut self) -> Self {
        self.clear(Level::Second, &(0..0));
        self.kept_from = 0;
        self
    }

    /// Whether points `other` ask of each file what these points ask, so the one holds what the
    /// other would read.
    #[must_use]
    pub fn reads_as(&self, other: &Self) -> bool {
        self.draws_as(other) && other.questions == self.questions
    }

    /// Whether these are of the same lines of the Mac as `other`, whomever each asks about.
    fn draws_as(&self, other: &Self) -> bool {
        other.temperatures.is_some() == self.temperatures.is_some() && other.lines == self.lines
    }

    /// What these points ask of each file.
    fn asked(&self) -> Asked<'_> {
        Asked {
            lines: &self.lines,
            questions: &self.questions,
        }
    }

    /// The level the last read read at.
    #[must_use]
    pub fn level(&self) -> Level {
        self.level
    }

    /// The lines the points hold, in the order a read takes them.
    #[must_use]
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    #[must_use]
    pub fn count(&self) -> usize {
        let spans = self.spans.as_ref();
        spans.map_or(self.places.len(), SpansRead::count)
    }

    /// How many points start before `second`. A chart can find either edge of a range
    /// without walking the history. Ticks in the same wall second stay together.
    #[must_use]
    pub fn count_before(&self, second: u64) -> usize {
        if let Some(spans) = &self.spans {
            return spans.count_before(second);
        }
        // Floor the timestamp to the wall second that holds it, as wall_second does.
        self.places
            .partition_point(|place| place.wall_ns / SECOND_NS < second)
    }

    /// The number of recorded ticks represented by this point, including ticks
    /// on which a particular reading was absent.
    #[must_use]
    pub fn ticks(&self, index: usize) -> u64 {
        assert!(index < self.count());
        let spans = self.spans.as_ref();
        spans.map_or(1, |spans| spans.ticks(index))
    }

    /// Where reading `index` stands, at the second level, since a span has no one place.
    #[must_use]
    pub fn place(&self, index: usize) -> &Place {
        assert_eq!(self.level, Level::Second, "a span has no one place");
        &self.places[index]
    }

    /// The first wall second point `index` stands for: its reading's, or its span's first.
    #[must_use]
    pub fn wall_second(&self, index: usize) -> u64 {
        if let Some(spans) = &self.spans {
            return spans.start(index);
        }
        self.places[index].wall_ns / SECOND_NS // floors to the second it was taken in
    }

    /// The highest reading of `line`, which the points hold, in the span of point `index`. At the
    /// second level a point stands only for its reading, which is then its highest.
    #[must_use]
    pub fn high(&self, index: usize, line: Line) -> Option<High> {
        if let Some(spans) = &self.spans {
            return spans.line(index, self.line_place(line))?.values.high;
        }
        let value = self.value(index, line)?;
        Some(High {
            value,
            name: self.place(index).name(),
        })
    }

    /// The seconds of each line the read could not take, oldest first.
    #[must_use]
    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    /// Whether a file, line or owner column needed for this read could not
    /// be recovered. An App-only request can be incomplete without line gaps.
    #[must_use]
    pub fn incomplete(&self) -> bool {
        self.incomplete || !self.gaps.is_empty()
    }

    /// The second the last of the wall minutes ends at that hold some of `seconds` and that the
    /// read needed what the recording kept for a day of: its seconds, where a read of ten-second
    /// spans answers in their place, or the rows of its single processes, which nothing else
    /// answers for. None where the recording has let go of none of them. The oldest go first, so
    /// what is left of `seconds` begins there.
    #[must_use]
    pub fn let_go_until(&self, seconds: &Range<u64>) -> Option<u64> {
        let minutes = self.let_go.iter().rev();
        let mut held = minutes.map(|&minute| minute_seconds(minute));
        let last = held.find(|held| held.start < seconds.end)?;
        (last.end > seconds.start).then_some(last.end)
    }

    /// The scan state and whether the scan reported any physical disks at this second.
    /// Requires a disk line. Summary spans have no single scan.
    #[must_use]
    pub fn disk_scan(&self, index: usize) -> Option<(DisksScan, bool)> {
        self.disk_scans.get(index).copied().flatten()
    }

    /// What `line`, which the points hold, reads at point `index`: its reading, or over a span the
    /// mean of its readings.
    #[must_use]
    pub fn value(&self, index: usize, line: Line) -> Option<f64> {
        if let Some(spans) = &self.spans {
            return spans.line(index, self.line_place(line))?.values.mean();
        }
        self.values[self.position(index, line)]?.value()
    }

    /// How many of the seconds point `index` stands for read `line`, which the points hold,
    /// whatever the number of disks or interfaces it adds up.
    #[must_use]
    pub fn seconds_read(&self, index: usize, line: Line) -> u64 {
        if let Some(spans) = &self.spans {
            let line = spans.line(index, self.line_place(line));
            return line.map_or(0, |line| line.values.count);
        }
        u64::from(self.value(index, line).is_some())
    }

    /// True where intact counters show no active time or no completed operations in a reading. A
    /// span keeps the mean of its readings and never tells.
    #[must_use]
    pub fn idle_at(&self, index: usize, line: Line) -> bool {
        if self.spans.is_some() {
            return false;
        }
        let position = self.position(index, line);
        let evidence = self.evidence[position];
        self.values[position] == Some(Sample::Idle)
            && evidence.refused == 0
            && evidence.dropped == 0
    }

    /// Observations behind this line over the point's entire span.
    #[must_use]
    pub fn evidence(&self, index: usize, line: Line) -> Evidence {
        if let Some(spans) = &self.spans {
            return spans.evidence(index, self.line_place(line));
        }
        self.evidence[self.position(index, line)]
    }

    /// Where the value of `line`, which the points hold, in reading `index` lies in `values`.
    fn position(&self, index: usize, line: Line) -> usize {
        let place = self.line_place(line);
        index.strict_mul(self.lines.len()).strict_add(place)
    }

    /// Where `line`, which the points hold, lies in `lines`.
    fn line_place(&self, line: Line) -> usize {
        let places = &self.line_places;
        let Ok(place) = places.binary_search_by_key(&line, |&(each, _)| each) else {
            unreachable!("the points hold the line");
        };
        places[place].1
    }

    /// The facts of the file that holds the newest point, none where the points hold none and took
    /// none from others.
    #[must_use]
    pub fn facts(&self) -> Option<&FileFacts> {
        Some(&self.facts.as_ref()?.1)
    }

    /// Takes the facts of `others`, which hold readings of the same Mac at another time, where
    /// these points hold none.
    pub fn facts_from(&mut self, others: &Self) {
        if self.count() == 0 {
            self.facts.clone_from(&others.facts);
        }
    }

    /// Whether the newest file's facts also describe this reading of the range.
    /// Files of one run share the facts recorded when the run started.
    #[must_use]
    pub fn facts_apply_to(&self, reading: &ReadingName) -> bool {
        assert_eq!(self.level, Level::Second);
        !self.different_facts
            || self
                .facts
                .as_ref()
                .is_some_and(|((_, run, _), _)| *run == reading.run)
    }

    /// The chip's two performance levels, the fastest first, as the facts of the file that
    /// holds the newest point name them.
    #[must_use]
    pub fn levels(&self) -> Option<&[NamedLevel; 2]> {
        self.facts.as_ref()?.1.levels.as_ref()
    }

    /// The wall clock when the Mac booted, in nanoseconds, as the facts of the file that holds
    /// the newest point give it.
    #[must_use]
    pub fn boot_wall_ns(&self) -> Option<u64> {
        self.facts.as_ref()?.1.boot_wall_ns
    }

    /// The whole-Mac readings the lines read.
    fn readings(&self) -> Vec<u16> {
        let mut readings = self.readings_of(|_| true);
        readings.extend(crate::lines::counts::LOSS_READINGS);
        if self.temperatures.is_some() {
            readings.extend(temperatures::READINGS);
        }
        readings.sort_unstable();
        readings.dedup();
        readings
    }

    /// The whole-Mac readings of the lines that read their readings' labels too.
    fn labelled(&self) -> Vec<u16> {
        self.readings_of(line_reads_labels)
    }

    /// The whole-Mac readings of the lines `chosen` picks, sorted, each once.
    fn readings_of(&self, chosen: impl Fn(Line) -> bool) -> Vec<u16> {
        let mut readings: Vec<u16> = self
            .lines
            .iter()
            .filter(|&&line| chosen(line))
            .flat_map(|&line| line_readings(line).iter().copied())
            .collect();
        readings.sort_unstable();
        readings.dedup();
        readings
    }

    fn clear(&mut self, level: Level, seconds: &Range<u64>) {
        self.first_stamp = u64::MAX;
        self.level = level;
        self.seconds = seconds.clone();
        self.owners.clear();
        self.owners_let_go = false;
        self.places.clear();
        self.disk_scans.clear();
        if let Some(surveys) = &mut self.temperatures {
            surveys.clear();
        }
        self.spans = None;
        self.values.clear();
        self.evidence.clear();
        self.facts = None;
        self.different_facts = false;
        self.newest_reading = None;
        self.gaps.clear();
        self.incomplete = false;
        self.let_go.clear();
    }

    /// The points of each second of `file`, of the lines of these points, a line that reads one
    /// of `refused`, the readings whose columns failed their checks, a gap of the file's minute.
    fn of_file(
        &self,
        file: &DecodedFile,
        refused: &[u16],
        offset_ns: i64,
    ) -> Result<Self, ReadError> {
        let mut points = self.file();
        points.of_file_append(file, refused, offset_ns)?;
        Ok(points)
    }

    fn of_file_append(
        &mut self,
        file: &DecodedFile,
        refused: &[u16],
        offset_ns: i64,
    ) -> Result<(), ReadError> {
        // Every decoded second has its tick, so the zip below leaves none out.
        assert_eq!(file.tables.ticks.len(), file.seconds.len());
        let first = self.places.len();
        assert!(first <= file.seconds.len());
        let facts = of_file_facts(&file.tables.facts)?;
        let levels = facts
            .levels
            .as_ref()
            .map(|levels| levels.each_ref().map(|level| level.logical_cpus));
        let mut labels = file.tables.labels.clone();
        labels.sort_unstable_by_key(|label| label.series);
        let gaps = self.of_file_gaps(file.tables.wall_minute, refused);
        for (tick, second) in file.tables.ticks.iter().zip(&file.seconds).skip(first) {
            let stamp = stamp_of(offset_ns, tick.continuous_ns);
            if stamp < self.kept_from {
                continue;
            }
            self.first_stamp = self.first_stamp.min(stamp);
            let machine = &file.machine
                [usize_from_u32(second.machine.start)..usize_from_u32(second.machine.end)];
            let readings =
                SecondReadings::new(tick, machine, levels, &labels).with_refused(refused);
            let place = Place {
                wall_ns: tick.wall_ns,
                boot: file.tables.boot,
                run: file.tables.run,
                part: file.tables.part,
                tick: tick.tick,
            };
            self.places.push(place);
            self.disk_scans.push(readings.disk_scan());
            if let Some(surveys) = &mut self.temperatures {
                surveys.push(Temperatures::read(machine).map(Arc::new));
            }
            self.of_file_losses(&place.name(), &readings.process_losses());
            self.of_file_lines(&readings, &gaps);
        }
        if !self.places.is_empty() {
            let minute = (file.tables.wall_minute, file.tables.run, file.tables.part);
            self.facts = Some((minute, facts));
        }
        Ok(())
    }

    /// Notes each line the file refuses a reading of, and gives which of the lines those are.
    fn of_file_gaps(&mut self, wall_minute: u64, refused: &[u16]) -> Vec<bool> {
        let minute = minute_seconds(wall_minute);
        let mut gaps = Vec::with_capacity(self.lines.len());
        for &line in &self.lines {
            let gap = line_readings(line)
                .iter()
                .any(|reading| refused.contains(reading));
            if gap {
                self.gaps.push(Gap {
                    line,
                    seconds: minute.clone(),
                });
            }
            gaps.push(gap);
        }
        gaps
    }

    fn of_file_lines(&mut self, readings: &SecondReadings<'_>, gaps: &[bool]) {
        for (&line, &gap) in self.lines.iter().zip(gaps) {
            let value = (!gap).then(|| line_sample(line, readings)).flatten();
            self.values.push(value);
            self.evidence.push(if gap {
                Evidence {
                    refused: 1,
                    ..Evidence::default()
                }
            } else {
                readings.evidence(
                    line,
                    matches!(value, Some(Sample::Value(_) | Sample::Unsigned(_))),
                )
            });
        }
    }

    fn of_file_losses(&mut self, name: &ReadingName, losses: &Losses) {
        let asked = Asked {
            lines: &self.lines,
            questions: &self.questions,
        };
        for (ranking, lost) in asked.lost(losses) {
            self.owners.push(Arc::new(FileOwners::loss(
                ranking,
                name.wall_second,
                Some(name),
                &lost,
            )));
        }
    }

    /// Points of the lines of these points that hold no reading and a gap of each line over wall
    /// seconds `seconds`, the seconds of a file whose bytes failed their checks.
    fn refused(&self, seconds: &Range<u64>) -> Self {
        let mut points = self.file();
        points.incomplete = true;
        for &line in &self.lines {
            points.gaps.push(Gap {
                line,
                seconds: seconds.clone(),
            });
        }
        points
    }

    /// Points of one file, of what these points ask.
    fn file(&self) -> Self {
        Self {
            kept_from: self.kept_from,
            questions: self.questions.clone(),
            temperatures: self.temperatures.as_ref().map(|_| Vec::new()),
            ..Self::new(&self.lines)
        }
    }

    fn can_reuse(&self, cached: &Self) -> bool {
        self.reads_as(cached) && cached.retention_matches(self.kept_from)
    }

    fn retention_matches(&self, kept_from: u64) -> bool {
        (self.kept_from..=self.first_stamp).contains(&kept_from)
    }

    /// Adds the points of `other` within wall seconds `seconds`, and its Apps.
    fn extend(&mut self, other: &Self, seconds: &Range<u64>) {
        assert!(self.reads_as(other));
        self.first_stamp = self.first_stamp.min(other.first_stamp);
        self.owners.extend(other.owners.iter().cloned());
        let lines = self.lines.len();
        let count = self.places.len();
        for (index, place) in other.places.iter().enumerate() {
            if seconds.contains(&(place.wall_ns / SECOND_NS)) {
                let start = index.strict_mul(lines);
                self.places.push(*place);
                self.disk_scans.push(other.disk_scans[index]);
                if let (Some(surveys), Some(source)) = (&mut self.temperatures, &other.temperatures)
                {
                    surveys.push(source[index].clone());
                }
                self.evidence
                    .extend_from_slice(&other.evidence[start..start.strict_add(lines)]);
                self.values
                    .extend_from_slice(&other.values[start..start.strict_add(lines)]);
            }
        }
        self.incomplete |= other.incomplete;
        self.gaps_take(&other.gaps, seconds);
        if let Some(facts) = &other.facts
            && let Some(newest) = self.places[count..].iter().map(Place::name).max()
        {
            self.different_facts |=
                other.different_facts || self.facts.as_ref().is_some_and(|held| held.1 != facts.1);
            if self.newest_reading.is_none_or(|held| newest > held) {
                self.newest_reading = Some(newest);
                self.facts = Some(facts.clone());
            }
        }
    }

    /// Puts the points in the order of their places.
    fn sort(&mut self) {
        let mut order: Vec<usize> = (0..self.count()).collect();
        order.sort_by_key(|&index| self.places[index].name());
        let lines = self.lines.len();
        // A destination names its source. Follow each cycle, carrying the
        // displaced first row through the swaps. Fixed indices mark visited rows.
        for first in 0..order.len() {
            let mut row = first;
            for _ in first..order.len() {
                let source = std::mem::replace(&mut order[row], row);
                if source == first {
                    break;
                }
                self.places.swap(row, source);
                self.disk_scans.swap(row, source);
                if let Some(surveys) = &mut self.temperatures {
                    surveys.swap(row, source);
                }
                let left = row.strict_mul(lines);
                let right = source.strict_mul(lines);
                for line in 0..lines {
                    let a = left.strict_add(line);
                    let b = right.strict_add(line);
                    self.values.swap(a, b);
                    self.evidence.swap(a, b);
                }
                row = source;
            }
            assert_eq!(order[row], row);
        }
        self.gaps_sort();
    }

    /// Takes in the part of each gap of `gaps` within wall seconds `seconds`.
    fn gaps_take(&mut self, gaps: &[Gap], seconds: &Range<u64>) {
        for gap in gaps {
            let within = gap.seconds.start.max(seconds.start)..gap.seconds.end.min(seconds.end);
            if !within.is_empty() {
                self.gaps.push(Gap {
                    line: gap.line,
                    seconds: within,
                });
            }
        }
    }

    /// Puts the gaps in the order of their seconds, each once, since two files of one minute,
    /// such as its minute file and a day file's hour, can both fail.
    fn gaps_sort(&mut self) {
        self.gaps
            .sort_by_key(|gap| (gap.seconds.start, gap.seconds.end, gap.line));
        self.gaps.dedup();
    }
}

/// Reads the recording's files through buffers it keeps from one read to the next.
pub struct Reader {
    owner: ReadOwner,
    listing: Listing,
    decoder: Room<FileDecoder>,
    /// The grouping of the open files' processes into Apps, made at the first read of Apps and
    /// kept, since each second's read groups them again.
    grouping: Option<AppGrouping>,
    /// The threads a read decodes a range's sealed files on at most.
    decode_threads: usize,
    /// The most bytes the answers one read takes from the rows of sealed minutes may keep.
    row_bytes_max: usize,
    open: OpenFileReader,
    open_window: ReadWindow,
    opens: OpenFilesDecoded,
    open_inodes: BTreeMap<FileName, u64>,
    directories: open_cache::Directories,
    /// Points of the open parts in the last read, charged together to one budget.
    open_points: Vec<OpenPart>,
    /// The files the reader has opened.
    files_read: u64,
    /// Only a fresh listing can put these minutes back on a chart.
    sealed: Vec<SealedMinute>,
    /// The spans of each sealed file the last read at a level of summaries took, which a later
    /// read takes rather than read the file again.
    summarized: Vec<Arc<summaries::SummarizedFile>>,
    evidence: BTreeMap<FileName, summaries::Coverage>,
    /// The test's hold on a read between its steps. Production watches none.
    steps: Box<dyn FnMut(ReadStep) + Send>,
    bounds: ListingBounds,
}

/// Checking the count keeps a worker from extending the owner's lifetime.
#[derive(Default)]
struct ReadOwner(Option<Weak<()>>);

impl ReadOwner {
    fn check(&self) -> Result<(), ReadError> {
        if let Some(owner) = &self.0
            && owner.strong_count() == 0
        {
            return Err(ReadError::Unreadable(io::ErrorKind::Interrupted));
        }
        Ok(())
    }
}

/// The entries a listing of each directory hands on at most, the format's bounds, which a test
/// lowers to reach them with a few files.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListingBounds {
    pub(crate) open_entries: usize,
    pub(crate) day_entries: usize,
}

/// The steps of a read, after each of which a test may change the recording as a seal or
/// retention would between the reader's listing of a directory and its opening of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadStep {
    /// The reader listed the day directory of the wall day.
    DayListed(u64),
    /// A file the reader listed was gone when it opened it.
    Gone(FileName),
}

/// A part remains active until a read has seen a later part of the same run
/// and checked for one last append.
struct OpenPart {
    name: FileName,
    minute: Minute,
    points: Points,
    closed: bool,
    /// Whether `Asked::folds` said so of the read it was read for.
    folded: bool,
    ticks: usize,
    labels: usize,
}

/// A sealed minute file a read used: its name, the minute, run and part of its seconds, and
/// their points.
struct SealedMinute {
    inode: u64,
    name: FileName,
    minute: Minute,
    points: Points,
}

/// A minute file a listing takes: its name, the minute, run and part of its seconds, and what the
/// last read kept of it, none where the read decodes it whole.
struct ListedMinute {
    name: FileName,
    minute: Minute,
    kept: Option<KeptMinute>,
}

impl ListedMinute {
    /// What to read of the file for `asked`, none where the last read kept all of it.
    fn unread<'a>(&'a self, asked: &'a Points) -> Option<&'a Points> {
        match &self.kept {
            Some(kept) => kept.lacking.as_ref(),
            None => Some(asked),
        }
    }
}

type DayEntries = (Vec<FileName>, BTreeMap<FileName, u64>, bool);

/// One listing of a day directory: the directory, the files of the recording it named, and
/// whether it is the day's last listing, after which a file gone when opened is a gap rather than
/// a reason to list the day again.
struct DayListing<'a> {
    day: &'a Directory,
    inodes: &'a BTreeMap<FileName, u64>,
    listed: &'a [FileName],
    last: bool,
    /// The oldest stamp of the files the recording holds, and 0 where the day's file holds no hour
    /// the recording may have let go of. The retention period deletes a file by its stamp, so it
    /// let go of an hour whose newest reading is older, though the day's file still holds it.
    oldest_stamp: u64,
}

impl DayListing<'_> {
    /// Opens the listed file `name` for a read.
    fn opened(&self, name: &FileName) -> Result<File, ReadError> {
        let file = regular_file_opened(self.day, name)?;
        self.verify(&file, name)?;
        Ok(file)
    }

    /// A rename after the listing means the listed generation disappeared.
    /// Retry the whole day before associating decoded rows with an inode.
    fn verify(&self, file: &File, name: &FileName) -> Result<(), ReadError> {
        if file
            .metadata()
            .map_err(|error| ReadError::of(&error))?
            .ino()
            != self.inodes[name]
        {
            return Err(ReadError::Unreadable(io::ErrorKind::NotFound));
        }
        Ok(())
    }
}

/// What becomes of a listed file the reader could not take.
enum Untaken {
    /// The read draws the file's seconds as a gap.
    Gap,
    /// The file was gone when opened, so the reader lists its day again.
    Gone,
}

/// The wall minute, run and part of a file's seconds, which a minute file and the open file it
/// replaces share.
type Minute = (u64, [u8; 16], u32);

/// A coexisting minute can change under the same name during recovery. Use the full
/// listing, since only a few open decoders survive a read.
struct OpenParts {
    names: Vec<FileName>,
    past_bound: bool,
}

impl OpenParts {
    fn stable(&self, name: FileName) -> bool {
        if self.past_bound {
            return false;
        }
        let FileName::Minute { run, part, .. } = name else {
            return true;
        };
        !self.names.iter().any(|name| open_part(name) == (run, part))
    }
}

/// The place of each of `lines` among them, in the order of the lines themselves. A line asked for
/// twice is read at its first.
fn line_places(lines: &[Line]) -> Vec<(Line, usize)> {
    let places = lines.iter().enumerate();
    let mut places: Vec<_> = places.map(|(place, &line)| (line, place)).collect();
    places.sort_unstable();
    places.dedup_by_key(|&mut (line, _)| line);
    places
}

/// Keeps in `held` the facts of `taken` where its file is newer than the one `held` names, by
/// their minute, then run and part, or where `held` names none.
fn facts_newer(held: &mut Option<(Minute, FileFacts)>, taken: &(Minute, FileFacts)) {
    if held.as_ref().is_none_or(|(minute, _)| taken.0 > *minute) {
        *held = Some(taken.clone());
    }
}

impl Reader {
    #[must_use]
    pub fn new() -> Self {
        Self {
            owner: ReadOwner::default(),
            listing: Listing::new(),
            decoder: Room::new(FileDecoder::new),
            grouping: None,
            decode_threads: read_threads(),
            row_bytes_max: open_cache::POINT_BYTES_MAX,
            open: OpenFileReader::new(),
            open_window: ReadWindow::default(),
            opens: OpenFilesDecoded::default(),
            open_points: Vec::new(),
            files_read: 0,
            sealed: Vec::new(),
            summarized: Vec::new(),
            evidence: BTreeMap::new(),
            open_inodes: BTreeMap::new(),
            directories: open_cache::Directories::default(),
            steps: Box::new(|_| {}),
            bounds: ListingBounds {
                open_entries: OPEN_ENTRIES_MAX,
                day_entries: DAY_ENTRIES_MAX,
            },
        }
    }

    /// A reader that keeps what it decodes of the open files in `opens`, with every other reader
    /// made from it.
    #[must_use]
    pub fn sharing(opens: &OpenFilesDecoded) -> Self {
        Self {
            opens: opens.clone(),
            ..Self::new()
        }
    }

    /// A reader that starts with what `other` keeps of the open files and of the sums of the sealed
    /// ones, such as for the page the user is about to turn to, which asks mostly what the page
    /// they look at does. It reads the seconds of a sealed minute again.
    #[must_use]
    pub fn starting_from(other: &Self) -> Self {
        Self {
            summarized: other.summarized.clone(),
            evidence: other.evidence.clone(),
            ..Self::sharing(&other.opens)
        }
    }

    /// Cancel reads when the last strong reference to this owner drops.
    /// A file already being decoded can finish. Reads return an interrupted
    /// error until a new owner is set. By default a reader has no owner.
    pub fn cancel_with(&mut self, owner: Weak<()>) {
        self.owner = ReadOwner(Some(owner));
    }

    /// A reader whose listings hand on at most `bounds` entries.
    #[cfg(test)]
    pub(crate) fn bounded(bounds: ListingBounds) -> Self {
        Self {
            bounds,
            ..Self::new()
        }
    }

    /// A reader that decodes on this thread alone, so a test counts what its reads keep.
    #[cfg(test)]
    pub(crate) fn on_one_thread() -> Self {
        Self {
            decode_threads: 1,
            ..Self::new()
        }
    }

    /// A reader whose answers from rows keep at most `row_bytes_max` bytes.
    #[cfg(test)]
    pub(crate) fn with_row_bytes(row_bytes_max: usize) -> Self {
        Self {
            row_bytes_max,
            ..Self::new()
        }
    }

    /// A reader that hands `steps` each step of its reads.
    #[cfg(test)]
    pub(crate) fn watched(steps: impl FnMut(ReadStep) + Send + 'static) -> Self {
        Self {
            steps: Box::new(steps),
            ..Self::new()
        }
    }

    /// The wall second of the newest reading before second `until` that the recording at
    /// `recording` holds, where a chart whose range the clock has passed ends: the newest second
    /// before `until` of the newest minute its open files and the minute files the period keep
    /// name that starts before it, or that minute's last such second where it holds no reading
    /// that passes its checks, so the chart draws it as a gap. A chart never ends after the clock,
    /// so a minute from a Mac whose clock ran ahead does not move its range away from the
    /// readings before the clock. None where the recording names no such minute or has no
    /// directory yet.
    ///
    /// # Errors
    ///
    /// Where the recording's directory, `open/`, a day directory or a file fails to open or read
    /// for a reason a read does not draw as a gap.
    pub fn newest_second(
        &mut self,
        recording: &Path,
        until: u64,
    ) -> Result<Option<u64>, ReadError> {
        let newest = self.newest_second_files(recording, until);
        self.decoder.give_back();
        newest
    }

    fn newest_second_files(
        &mut self,
        recording: &Path,
        until: u64,
    ) -> Result<Option<u64>, ReadError> {
        self.owner.check()?;
        let root = match Directory::open(recording) {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ReadError::of(&error)),
        };
        let minutes_end = until.div_ceil(60);
        let window = ReadWindow::saved(&root);
        let open_wall_minute = self.newest_second_open(&root, minutes_end, &window)?;
        self.owner.check()?;
        let sealed_wall_minute = self.newest_second_sealed(&root, minutes_end, window.kept_from)?;
        self.owner.check()?;
        let Some(wall_minute) = open_wall_minute.max(sealed_wall_minute) else {
            return Ok(None);
        };

        assert!(wall_minute < minutes_end);
        let minute = minute_seconds(wall_minute);
        let seconds = minute.start..minute.end.min(until);
        let last = seconds.end.strict_sub(1);
        let mut points = Points::new(&[]);
        self.read_seconds(recording, seconds, &mut points)?;
        Ok(Some(
            points
                .count()
                .checked_sub(1)
                .map_or(last, |newest| points.wall_second(newest)),
        ))
    }

    /// The newest wall minute before `minutes_end` the header of an open file of `root` names,
    /// none where no open file names one, as where each fails its checks, which names no day.
    fn newest_second_open(
        &mut self,
        root: &Directory,
        minutes_end: u64,
        window: &ReadWindow,
    ) -> Result<Option<u64>, ReadError> {
        let open = root
            .open_directory(&Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        let mut names = Vec::new();
        self.listing
            .list(&open, self.bounds.open_entries, |name| {
                if let Ok(parsed @ FileName::Open { .. }) = name_parse("open", name) {
                    names.push(parsed);
                }
            })
            .map_err(|error| ReadError::of(&error))?;

        let mut newest = None;
        for name in names {
            match self.newest_second_open_minute(&open, &name, window) {
                Ok(Some(wall_minute)) if wall_minute < minutes_end => {
                    newest = newest.max(Some(wall_minute));
                }
                Ok(Some(_) | None) | Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(newest)
    }

    /// An open name carries no retention stamp. Once a cutoff exists, only a part
    /// with a retained tick can determine the end of the live range.
    fn newest_second_open_minute(
        &mut self,
        open: &Directory,
        name: &FileName,
        window: &ReadWindow,
    ) -> Result<Option<u64>, ReadError> {
        let file = match self.file_opened(open, name) {
            Ok(file) => file,
            // A seal deleted the file after the listing, once it had renamed in the minute file
            // the newest day's listing finds.
            Err(ReadError::Unreadable(io::ErrorKind::NotFound)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let tables = &mut self.decoder.taken().decoded.tables;
        if window.kept_from > 0 {
            let read = self.open.read_tables(&file, tables);
            if let Some(error) = read.unreadable {
                return Err(ReadError::Unreadable(error));
            }
            let offset = window.open_offset_ns(tables);
            if !read.header
                || !tables
                    .ticks
                    .iter()
                    .any(|tick| stamp_of(offset, tick.continuous_ns) >= window.kept_from)
            {
                return Ok(None);
            }
        } else if !self
            .open
            .read_header(&file, tables)
            .map_err(ReadError::Unreadable)?
        {
            // The appender has made the file and not yet written its header.
            return Ok(None);
        }

        name.open_check(tables)?;
        Ok(Some(tables.wall_minute))
    }

    /// The newest wall minute before `minutes_end` of a minute file the period keeps, from the
    /// newest day directory of `root` that holds one, since a day directory holds only the
    /// minutes of its wall day. None where no day directory holds one.
    fn newest_second_sealed(
        &mut self,
        root: &Directory,
        minutes_end: u64,
        stamp_kept_min: u64,
    ) -> Result<Option<u64>, ReadError> {
        for wall_day in self.days_held(root)? {
            self.owner.check()?;
            let day = match day_opened(root, wall_day) {
                Ok(Some(day)) => day,
                // Retention deleted the day since the listing, or a link stands under its name,
                // which a read draws as a gap.
                Ok(None) | Err(ReadError::Refused) => continue,
                Err(error) => return Err(error),
            };

            let (names, _, _) = self.days_listed_names(&day, wall_day)?;
            let newest = names
                .iter()
                .filter_map(|name| match *name {
                    FileName::Minute {
                        wall_minute, stamp, ..
                    } if stamp >= stamp_kept_min && wall_minute < minutes_end => Some(wall_minute),
                    _ => None,
                })
                .max();
            if newest.is_some() {
                return Ok(newest);
            }
        }
        Ok(None)
    }

    /// The wall days that have a day directory in `root`, newest first.
    fn days_held(&mut self, root: &Directory) -> Result<Vec<u64>, ReadError> {
        let mut days = Vec::new();
        self.listing
            .list(root, DAY_DIRECTORIES_MAX, |name| {
                if let Ok(day) = day_of_date(name) {
                    days.push(day);
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        days.sort_unstable_by_key(|&day| Reverse(day));
        Ok(days)
    }

    /// The files the reader has opened since it was made.
    #[must_use]
    pub fn files_read(&self) -> u64 {
        self.files_read
    }

    /// Reads into `points` what the recording at `recording` holds of wall seconds `seconds` for a
    /// chart whose plot is `plot_pixels` device pixels wide, at the level the range and the width
    /// give (`crate::level::level_for`), so a read at the second level covers fewer seconds than
    /// ten times the width, and never more than ten times `crate::level::PLOT_PIXELS_MAX`.
    ///
    /// # Panics
    ///
    /// Where the plot has no pixel, where `seconds` ends before it starts or covers more than
    /// `RetentionPeriod::SECONDS_MAX`, the longest a recording keeps a reading, or where it ends
    /// after the last day a day directory can be named for, `crate::names::WALL_DAY_END`.
    pub fn read(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        plot_pixels: u32,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        let level = level_for(seconds.end.strict_sub(seconds.start), plot_pixels);
        self.read_at(recording, seconds, level, points)
    }

    /// Reads into `points` each reading the recording at `recording` holds of wall seconds
    /// `seconds`, as a readout of the seconds of one span reads them, whatever level a chart of
    /// them reads.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts, or covers more than an hour, the widest span a
    /// summary covers.
    pub fn read_seconds(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        self.read_seconds_of(recording, seconds, Runs::Every, points)
    }

    /// Reads into `points` each reading run `run` took of wall seconds `seconds`, as
    /// `read_seconds` reads every run's, opening only that run's files.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts, or covers more than an hour.
    pub fn read_run_seconds(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        run: [u8; 16],
        points: &mut Points,
    ) -> Result<(), ReadError> {
        self.read_seconds_of(recording, seconds, Runs::Only(run), points)
    }

    /// Reads into `points` each reading the files of `runs` hold of wall seconds `seconds`.
    fn read_seconds_of(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        runs: Runs,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        assert!(
            seconds.end.strict_sub(seconds.start) <= Level::Hour.span_seconds(),
            "a read of seconds covers at most an hour"
        );
        self.read_at_runs(recording, seconds, Level::Second, runs, points)
    }

    /// Reads into `points` what the recording at `recording` holds of wall seconds `seconds` at
    /// `level`: at the second level each reading, from the minute files and the open files, and at
    /// a level of summaries each span that starts within `seconds`, from the coarsest files that
    /// keep it. The caller names the level, so a page can read the seconds its other readings need
    /// at the level of its charts' range, though they run past that range.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts or covers more than `RetentionPeriod::SECONDS_MAX`,
    /// where it ends after `crate::names::WALL_DAY_END`, or where a read at the second level
    /// covers more than ten times `crate::level::PLOT_PIXELS_MAX` seconds, which no chart reads
    /// there, though it reads a second before its range.
    pub fn read_at(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        self.read_at_runs(recording, seconds, level, Runs::Every, points)
    }

    /// Reads into `points` what the files of `runs` hold of wall seconds `seconds` at `level`, as
    /// `read_at` reads every run's.
    fn read_at_runs(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        runs: Runs,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        let read = self.read_at_runs_files(recording, seconds, level, runs, points);
        self.decoder.give_back();
        read
    }

    fn read_at_runs_files(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        runs: Runs,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        assert!(seconds.start <= seconds.end);
        // A recording keeps no reading longer than its retention period, so a longer range is a
        // caller's bug, and the bound bounds the days the read lists.
        assert!(
            seconds.end.strict_sub(seconds.start) <= RetentionPeriod::SECONDS_MAX,
            "a read covers at most the longest retention period"
        );
        assert!(
            seconds.end <= WALL_DAY_END.strict_mul(Period::Day.seconds()),
            "a read ends by the last day a day directory can be named for"
        );
        if level == Level::Second {
            assert!(
                seconds.end.strict_sub(seconds.start) <= u64::from(PLOT_PIXELS_MAX).strict_mul(10),
                "a read of seconds covers at most what any chart's widest plot reads"
            );
        }
        self.owner.check()?;
        points.clear(level, &seconds);
        let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
        let window = ReadWindow::saved(&root);
        if window.open_clock() != self.open_window.open_clock() {
            self.open_points.clear();
        }
        points.kept_from = window.kept_from;
        self.open_window = window;
        let plan = Plan::new(&seconds, level, points.kept_from).taking(runs);
        if level > Level::Second {
            self.sealed = Vec::new();
            points.seconds = plan.seconds().clone();
            let mut left = open_cache::POINT_BYTES_MAX;
            return self.read_summaries(&root, &plan, points, &mut left);
        }

        self.read_at_runs_seconds(&root, &plan, points)?;
        // A read of seconds the recording let go of takes no file, and what its caller reads next
        // is the spans around them, which the last read of spans may have kept.
        if !self.sealed.is_empty() {
            self.summarized = Vec::new();
        }
        Ok(())
    }

    fn read_at_runs_seconds(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let parts = self.read_opens(root, plan, points)?;
        let available = self.intact_opens();
        let mut sealed = self.read_sealed(root, plan, points, &available)?;
        // An open file the listing left out may hold any minute of the plan, of any day.
        if parts.past_bound {
            let gap = points.refused(plan.seconds());
            points.extend(&gap, plan.seconds());
        }

        for part in &self.open_points {
            self.owner.check()?;
            // A minute file replaces the open file of its minute, run and part.
            if !sealed.iter().any(|file| file.minute == part.minute) {
                points.extend(&part.points, plan.seconds());
            }
        }
        points.sort();
        sealed.retain(|entry| parts.stable(entry.name));
        self.sealed = sealed;
        self.owner.check()
    }

    /// The same open parts are candidates at every chart level.
    fn intact_opens(&self) -> BTreeSet<Minute> {
        self.open_points
            .iter()
            .filter(|part| !part.points.incomplete())
            .map(|part| part.minute)
            .collect()
    }

    /// Refresh the open parts' points for this plan. Return the names and whether
    /// the listing reached its bound and could have left out a part.
    fn read_opens(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &Points,
    ) -> Result<OpenParts, ReadError> {
        let mut opens = self.opens.take();
        let read = self.read_opens_into(&mut opens, root, plan, points);
        self.opens.give_back(opens);
        read
    }

    fn read_opens_into(
        &mut self,
        opens: &mut Vec<OpenDecoded>,
        root: &Directory,
        plan: &Plan,
        points: &Points,
    ) -> Result<OpenParts, ReadError> {
        let open = root
            .open_directory(&Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        let (mut names, past_bound) = self.read_opens_names(&open, plan)?;
        // Earlier parts of one run cannot grow. Only their points need to survive.
        names.sort_by_key(|name| open_cache::open_order(opens, name));
        let mut left = open_cache::POINT_BYTES_MAX;
        let folds = points.asked().folds(plan.level());
        let mut previous = std::mem::take(&mut self.open_points);
        for (index, name) in names.iter().enumerate() {
            self.owner.check()?;
            let (run, _) = open_part(name);
            let newest = names
                .get(index.strict_add(1))
                .is_none_or(|next| open_part(next).0 != run);
            let kept = previous
                .iter()
                .position(|part| {
                    part.name == *name && part.folded == folds && points.can_reuse(&part.points)
                })
                .map(|index| previous.swap_remove(index));
            if !newest && let Some(part @ OpenPart { closed: true, .. }) = kept {
                part.points.charge_open(&mut left)?;
                self.open_points.push(part);
                continue;
            }

            let mut decoded = open_cache::open_decoder(opens, *name);
            let file = self.read_opens_file(&open, (points, folds), &mut decoded, &mut left, kept);
            let ticks_read = decoded.read.file().seconds.len();
            let labels = decoded.read.file().tables.labels.len();
            opens.push(decoded);
            match file {
                Ok(Some((minute, part_points))) => self.open_points.push(OpenPart {
                    name: *name,
                    minute,
                    points: part_points,
                    closed: !newest,
                    folded: folds,
                    ticks: ticks_read,
                    labels,
                }),
                Ok(None) => {}
                Err(ReadError::Refused) => {
                    let refused = read_opens_refused(*name, plan, points);
                    refused.points.charge_open(&mut left)?;
                    self.open_points.push(refused);
                }
                Err(error) => return Err(error),
            }
        }
        self.open_points.sort_by_key(|part| part.closed);
        // A read of other hours leaves what was decoded of the open minute to the next read of it.
        opens.retain(|open| self.open_inodes.contains_key(&open.name));
        Ok(OpenParts { names, past_bound })
    }

    /// The minute and the points of the file of `open` that `held` names, of the lines of
    /// `points`, none where the file holds nothing, read on from what `held` holds of it, as a read
    /// that `folds` its owners keeps them.
    fn read_opens_file(
        &mut self,
        open: &Directory,
        (points, folds): (&Points, bool),
        held: &mut OpenDecoded,
        left: &mut usize,
        kept: Option<OpenPart>,
    ) -> Result<Option<(Minute, Points)>, ReadError> {
        let name = held.name;
        let listed = self.open_inodes.get(&name).copied();
        let Some((minute, stopped)) = self.read_opens_file_decode(open, held)? else {
            return Ok(None);
        };
        let decoded = held.read.file();
        let prefix = kept.filter(|part| {
            listed == self.open_inodes.get(&name).copied()
                && part.minute == minute
                && !part.points.incomplete()
                && part.ticks <= decoded.seconds.len()
                && (part.labels == decoded.tables.labels.len()
                    || !points.lines.iter().copied().any(line_reads_labels))
        });
        let mut file = match prefix {
            Some(part) if part.ticks == decoded.seconds.len() => {
                part.points.charge_open(left)?;
                let mut file = part.points;
                file.incomplete = stopped;
                return Ok(Some((minute, file)));
            }
            // A cutoff through this part changes the indexing of its retained ticks.
            Some(part) if part.points.places.len() == part.ticks => part.points,
            _ => points.file(),
        };
        let offset_ns = self.open_window.open_offset_ns(&decoded.tables);
        file.kept_from = points.kept_from;
        file.of_file_append(decoded, &[], offset_ns)?;
        rows_owners(
            &mut self.grouping,
            held,
            (points.asked(), folds),
            (points.kept_from, offset_ns),
            (&mut file, left),
        )?;
        file.incomplete |= stopped;
        Ok(Some((minute, file)))
    }

    /// Reads on the file of `open` that `held` names and returns its minute, none where it holds
    /// nothing.
    fn read_opens_file_decode(
        &mut self,
        open: &Directory,
        held: &mut OpenDecoded,
    ) -> Result<Option<(Minute, bool)>, ReadError> {
        let OpenDecoded {
            name,
            inode,
            read,
            grouped,
        } = held;
        let file = match self.file_opened(open, name) {
            Ok(file) => file,
            // A seal deleted the file after the listing, once it had renamed in the minute file
            // the read finds when it lists the days.
            Err(ReadError::Unreadable(io::ErrorKind::NotFound)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let opened = file
            .metadata()
            .map_err(|error| ReadError::of(&error))?
            .ino();
        self.opened_generation(*name, opened);
        if inode.replace(opened) != Some(opened) {
            read.restart();
            grouped.clear();
        }
        let recovered = self.open.read_on(&file, read);
        if let Some(kind) = recovered.unreadable {
            return Err(ReadError::Unreadable(kind));
        }
        if !recovered.header {
            // The appender has made the file and not yet written its header, and a seal takes
            // such a file to hold nothing.
            return Ok(None);
        }

        name.open_check(&read.file().tables)?;
        Ok(Some((
            read_opens_file_minute(read.file()),
            recovered.stopped_early,
        )))
    }

    /// Add the sealed readings to the result and return the files that supplied them.
    fn read_sealed(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &mut Points,
        available: &BTreeSet<Minute>,
    ) -> Result<Vec<SealedMinute>, ReadError> {
        let mut sealed = Vec::new();
        let mut evidence = BTreeMap::new();
        let (mut summarized, mut missing) = (BTreeSet::new(), BTreeSet::new());
        let refused = self.days_listed(root, plan, |reader, listing| {
            if !reader.read_sealed_listed(listing, plan, points, &mut sealed)? {
                return Ok(false);
            }
            let gone = (&mut summarized, &mut missing);
            reader.known_inputs(listing, plan, &mut evidence, gone)?;
            Ok(true)
        })?;
        self.evidence = evidence;
        let let_go = summarized.difference(available);
        points.let_go.extend(let_go.map(|minute| minute.0));
        missing.append(&mut summarized);
        for minute in missing.difference(available) {
            let gap = points.refused(&minute_seconds(minute.0));
            points.extend(&gap, plan.seconds());
        }
        sealed.retain(|file| !(file.points.incomplete() && available.contains(&file.minute)));
        for file in &sealed {
            self.owner.check()?;
            points.extend(&file.points, plan.seconds());
        }
        for seconds in refused {
            let gap = points.refused(&seconds);
            points.extend(&gap, plan.seconds());
        }
        Ok(sealed)
    }

    /// Hands each listing of the day directories of `plan` in `root` to `listed`, and lists a day
    /// again where `listed` finds a file gone when opened, since a seal or retention may delete a
    /// file between the listing and its open, up to `DAY_LISTINGS` listings of the day. Returns
    /// the wall seconds of each day whose directory failed its checks or whose listing stopped at
    /// its bound, which the read draws as a gap.
    fn days_listed(
        &mut self,
        root: &Directory,
        plan: &Plan,
        mut listed: impl FnMut(&mut Self, &DayListing<'_>) -> Result<bool, ReadError>,
    ) -> Result<Vec<Range<u64>>, ReadError> {
        let mut refused = Vec::new();
        let mut oldest = None;
        for wall_day in plan.days() {
            self.owner.check()?;
            let day = match day_opened(root, wall_day) {
                Ok(Some(day)) => day,
                Ok(None) => continue,
                Err(ReadError::Refused) => {
                    refused.push(day_seconds(wall_day));
                    continue;
                }
                Err(error) => return Err(error),
            };
            self.directories.observe(wall_day, &day)?;
            for listing in 1..=DAY_LISTINGS {
                let (names, inodes, past_bound) = self.days_listed_names(&day, wall_day)?;
                if past_bound {
                    refused.push(day_seconds(wall_day));
                }
                let oldest_stamp = match oldest {
                    _ if !days_listed_hours_lacking(&names) => 0,
                    Some(stamp) => stamp,
                    None => *oldest.insert(self.days_listed_oldest_stamp(root)?),
                };
                let listing = DayListing {
                    day: &day,
                    listed: &names,
                    inodes: &inodes,
                    last: listing == DAY_LISTINGS,
                    oldest_stamp,
                };
                if listed(self, &listing)? {
                    break;
                }
            }
        }
        Ok(refused)
    }

    /// The oldest stamp of the files the recording in `root` holds, or 0 where a day cannot be
    /// listed whole, since an older file may be in it.
    fn days_listed_oldest_stamp(&mut self, root: &Directory) -> Result<u64, ReadError> {
        let mut oldest = u64::MAX;
        for wall_day in self.days_held(root)? {
            self.owner.check()?;
            let day = match day_opened(root, wall_day) {
                Ok(Some(day)) => day,
                // Retention deleted the day since the listing, or a link stands under its name.
                Ok(None) | Err(ReadError::Refused) => continue,
                Err(ReadError::Unreadable(_)) => return Ok(0),
            };

            let date = date_name(wall_day);
            let listed = self
                .listing
                .list(&day, self.bounds.day_entries, |name| {
                    if let Ok(
                        FileName::Minute { stamp, .. }
                        | FileName::Hour { stamp, .. }
                        | FileName::Day { stamp, .. },
                    ) = name_parse(date.as_str(), name)
                    {
                        oldest = oldest.min(stamp);
                    }
                })
                .map_err(|error| ReadError::of(&error))?;
            if listed.past_bound {
                return Ok(0);
            }
        }
        Ok(oldest)
    }

    /// Adds to `sealed` each minute file of `listing` that `plan` takes and `sealed` does not have,
    /// with what it answers of `points`. False where a file was gone when opened, on a listing
    /// before the day's last, so that the day is to be listed again, which takes the files read
    /// after it from the reader rather than decode them again. It decodes the files on several
    /// threads, then takes them in the listing's order.
    fn read_sealed_listed(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        points: &Points,
        sealed: &mut Vec<SealedMinute>,
    ) -> Result<bool, ReadError> {
        let listed = self.read_sealed_listed_kept(listing, plan, points, sealed)?;
        let unread: Vec<(&FileName, &Points)> = listed
            .iter()
            .filter_map(|listed| Some((&listed.name, listed.unread(points)?)))
            .collect();
        let opened = AtomicU64::new(0);
        let row_bytes = SharedBudget::new(self.row_bytes_max);
        let kept = listed.iter().filter_map(|listed| listed.kept.as_ref());
        let kept = kept.map(|kept| &kept.points);
        for points in sealed.iter().map(|file| &file.points).chain(kept) {
            row_bytes.charge(row_owners_bytes(&points.owners))?;
        }
        let files = (unread.len(), self.decode_threads);
        let decoded = self.files_decoded(files, |decoder, index| {
            let (name, asked) = unread[index];
            let file = listing.opened(name)?;
            opened.fetch_add(1, AtomicOrdering::Relaxed);
            let read = decoder.read_sealed_minute(&file, name, asked, &asked.readings())?;
            row_bytes.charge(row_owners_bytes(&read.owners))?;
            Ok(read)
        });
        self.files_read = self.files_read.strict_add(opened.into_inner());

        let mut decoded = decoded?.into_iter();
        let mut gone = false;
        let first = sealed.len();
        for ListedMinute { name, minute, kept } in listed {
            self.owner.check()?;
            let minute_points = match kept {
                Some(KeptMinute {
                    points,
                    lacking: None,
                }) => points,
                kept => match decoded.next() {
                    Some(Ok(read)) => match kept {
                        Some(kept) => kept.joined(points, read),
                        None => read,
                    },
                    Some(Err(error)) => match self.untaken(error, name, listing.last)? {
                        Untaken::Gap => points.refused(&minute_seconds(minute.0)),
                        Untaken::Gone => {
                            gone = true;
                            continue;
                        }
                    },
                    None => unreachable!("each file unread is decoded once"),
                },
            };
            let taken = SealedMinute {
                inode: listing.inodes[&name],
                name,
                minute,
                points: minute_points,
            };
            sealed.push(taken);
        }
        if gone {
            self.sealed.extend(sealed.drain(first..));
        }
        assert!(decoded.next().is_none());
        Ok(!gone)
    }

    /// What `decode` makes of each of `count` files by its index, in their order. It decodes them
    /// on at most `threads` threads.
    fn files_decoded<T: Send>(
        &mut self,
        (count, threads): (usize, usize),
        decode: impl Fn(&mut FileDecoder, usize) -> T + Sync,
    ) -> Result<Vec<T>, ReadError> {
        self.owner.check()?;
        // Most seconds seal no minute, so their reads take no room.
        if count == 0 {
            return Ok(Vec::new());
        }

        // A read of many files comes after a long hide or a range switch, so the other threads'
        // decoders end with it rather than hold a minute's rows each in the app's footprint.
        let mut helpers: Vec<FileDecoder> = (1..count.min(threads))
            .map(|_| FileDecoder::new())
            .collect();
        let owner = &self.owner;
        decoded_on_threads(
            (self.decoder.taken(), &mut helpers),
            count,
            &|| owner.check(),
            &decode,
        )
    }

    /// Each minute file of `listed` that `plan` takes and `sealed` does not, in the listing's
    /// order, with what the last read kept of it that `points` ask, none where the read is to
    /// decode it whole.
    fn read_sealed_listed_kept(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        points: &Points,
        sealed: &[SealedMinute],
    ) -> Result<Vec<ListedMinute>, ReadError> {
        let mut listed_minutes = Vec::new();
        for name in plan.files(listing.listed, &[]) {
            self.owner.check()?;
            let FileName::Minute {
                wall_minute,
                run,
                part,
                ..
            } = name
            else {
                unreachable!("a read at the second level takes only minute files");
            };
            if sealed.iter().any(|taken| taken.name == name) {
                continue;
            }
            let kept = self
                .sealed
                .iter()
                .position(|kept| {
                    kept.name == name
                        && kept.inode == listing.inodes[&name]
                        && KeptMinute::serves(&kept.points, points)
                })
                .map(|index| KeptMinute::of(self.sealed.swap_remove(index).points, points));
            listed_minutes.push(ListedMinute {
                name,
                minute: (wall_minute, run, part),
                kept,
            });
        }
        Ok(listed_minutes)
    }

    /// What becomes of the file `name`, listed in a day directory, whose read failed with
    /// `error`: a gap where its bytes failed their checks, or where it was gone when opened on
    /// the day's `last` listing, and a listing again where it was gone before that.
    fn untaken(
        &mut self,
        error: ReadError,
        name: FileName,
        last: bool,
    ) -> Result<Untaken, ReadError> {
        match error {
            ReadError::Refused => Ok(Untaken::Gap),
            ReadError::Unreadable(io::ErrorKind::NotFound) => {
                (self.steps)(ReadStep::Gone(name));
                Ok(if last { Untaken::Gap } else { Untaken::Gone })
            }
            ReadError::Unreadable(_) => Err(error),
        }
    }

    /// Opens the file `name` of `directory` for a read, as `regular_file_opened` does, counting
    /// it read.
    fn file_opened(&mut self, directory: &Directory, name: &FileName) -> Result<File, ReadError> {
        self.owner.check()?;
        let file = regular_file_opened(directory, name)?;
        self.files_read = self.files_read.strict_add(1);
        Ok(file)
    }

    /// The open files of `open` that may hold a second of `plan`, and whether the listing stopped
    /// at its bound.
    fn read_opens_names(
        &mut self,
        open: &Directory,
        plan: &Plan,
    ) -> Result<(Vec<FileName>, bool), ReadError> {
        let mut names = Vec::new();
        let mut inodes = BTreeMap::new();
        let listed = self
            .listing
            .list_inodes(open, self.bounds.open_entries, |name, inode| {
                if let Ok(
                    parsed @ FileName::Open {
                        minute_of_day, run, ..
                    },
                ) = name_parse("open", name)
                {
                    inodes.insert(parsed, inode);
                    if plan.takes_run(run) && plan.takes_open(minute_of_day) {
                        names.push(parsed);
                    }
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        let past_bound = listed.past_bound;
        self.keep_open_generations(inodes);
        Ok((names, past_bound))
    }

    /// The files of `day`, the directory of `wall_day`, that are the recording's, and whether the
    /// listing stopped at its bound.
    fn days_listed_names(
        &mut self,
        day: &Directory,
        wall_day: u64,
    ) -> Result<DayEntries, ReadError> {
        let date = date_name(wall_day);
        let mut inodes = BTreeMap::new();
        let mut names = Vec::new();
        let listed = self
            .listing
            .list_inodes(day, self.bounds.day_entries, |name, inode| {
                if let Ok(parsed) = name_parse(date.as_str(), name) {
                    inodes.insert(parsed, inode);
                    names.push(parsed);
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        (self.steps)(ReadStep::DayListed(wall_day));
        self.owner.check()?;
        Ok((names, inodes, listed.past_bound))
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// Opens the file `name` of `directory` for a read, and refuses it unless it is a regular file,
/// since a reader never follows a link, waits on a FIFO or reads a device a crafted recording
/// names (docs/recording-format.md, Every read checks its bytes and bounds).
fn regular_file_opened(directory: &Directory, name: &FileName) -> Result<File, ReadError> {
    directory
        .open_regular(&name.name())
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData => ReadError::Refused,
            _ => ReadError::of(&error),
        })
}

/// What the encoded facts `facts` tell a page.
fn of_file_facts(facts: &[u8]) -> Result<FileFacts, ReadError> {
    let facts = facts_decode(facts)?;
    let levels = match facts.levels {
        Some([fastest, slower]) => {
            Some([of_file_facts_level(fastest)?, of_file_facts_level(slower)?])
        }
        None => None,
    };
    Ok(FileFacts {
        model: of_file_facts_text(facts.model)?,
        chip: of_file_facts_text(facts.chip)?,
        architecture: of_file_facts_text(facts.architecture)?,
        cpu_cores: facts.cpu_cores,
        gpu_cores: facts.gpu_cores,
        memory_bytes: facts.memory_bytes,
        levels,
        boot_wall_ns: facts.boot_wall_ns,
    })
}

/// The level `level` names, refused where its name is not UTF-8, which macOS never gives.
fn of_file_facts_level(level: PerformanceLevel<'_>) -> Result<NamedLevel, ReadError> {
    Ok(NamedLevel {
        name: of_file_facts_utf8(level.name)?,
        logical_cpus: level.logical_cpus,
    })
}

/// The text fact `text`, none where the facts name none, refused where it is not UTF-8, which the
/// collector never writes.
fn of_file_facts_text(text: Option<&[u8]>) -> Result<Option<String>, ReadError> {
    text.map(of_file_facts_utf8).transpose()
}

/// The text `text` of a file's facts, refused where it is not UTF-8.
fn of_file_facts_utf8(text: &[u8]) -> Result<String, ReadError> {
    let text = std::str::from_utf8(text).map_err(|_| ReadError::Refused)?;
    Ok(text.to_owned())
}

/// Whether the directory at `recording` is a recording a reader reads: one that holds `open/`,
/// which opening a recording makes before it writes any file. A folder of other files and a
/// recording's own `open/` are not, while a recording that holds no reading yet is. It writes
/// nothing.
///
/// # Errors
///
/// Where `recording` or its `open/` does not open as a directory.
pub fn recording_check(recording: &Path) -> Result<(), ReadError> {
    let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
    root.open_directory(&Name::text("open"))
        .map_err(|error| ReadError::of(&error))?;
    Ok(())
}

/// The retention period and the first retained second on the saved recording
/// clock. Read the policy only once so a concurrent change cannot split the pair.
///
/// # Errors
///
/// Where the recording's directory cannot be opened for a reason other than absence.
pub fn retained_window(recording: &Path) -> Result<Option<(u64, u64)>, ReadError> {
    match Directory::open(recording) {
        Ok(root) => {
            let window = ReadWindow::saved(&root);
            Ok(Some((window.period, window.kept_from)))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ReadError::of(&error)),
    }
}

/// The first retained second on the saved recording clock. The cutoff is inclusive.
/// A lost clock or unreadable period keeps everything. An absent recording returns
/// `None` so live views can distinguish it from a recording with no cutoff.
///
/// # Errors
///
/// Where the recording's directory cannot be opened for a reason other than absence.
pub fn kept_from(recording: &Path) -> Result<Option<u64>, ReadError> {
    Ok(retained_window(recording)?.map(|(_, first)| first))
}

/// How many seconds before its newest the recording at `recording` keeps: its retention period,
/// or as long as a recording may keep where the period does not read, since a reader then keeps
/// every file. None where the recording has no directory yet.
///
/// # Errors
///
/// Where the recording's directory does not open for any other reason.
pub fn kept_seconds(recording: &Path) -> Result<Option<u64>, ReadError> {
    let root = match Directory::open(recording) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::of(&error)),
    };
    Ok(Some(period_kept(&root).map_or(
        RetentionPeriod::SECONDS_MAX,
        RetentionPeriod::seconds,
    )))
}

/// The period whose files a reader of the recording at `root` keeps, none where it keeps every
/// file, as where the period does not read or open, which says nothing of how long the user
/// meant, so the process then deletes none.
fn period_kept(root: &Directory) -> Option<RetentionPeriod> {
    RetentionPeriod::read(root).ok()
}

/// A read uses the same saved clock for its cutoff and for correcting open parts.
/// A missing clock or unreadable period keeps every tick until the next seal.
#[derive(Debug, Default, Eq)]
struct ReadWindow {
    period: u64,
    kept_from: u64,
    clock: Option<Clock>,
}

impl ReadWindow {
    fn saved(root: &Directory) -> Self {
        let Some(period) = period_kept(root) else {
            return Self {
                period: RetentionPeriod::SECONDS_MAX,
                ..Self::default()
            };
        };
        let clock = Clock::saved(root).ok().flatten();
        Self {
            period: period.seconds(),
            kept_from: clock.as_ref().map_or(0, |clock| clock.kept_from(period)),
            clock,
        }
    }

    fn open_offset_ns(&self, tables: &OpenTables) -> i64 {
        let recorded = tables.retention_offset_ns;
        self.clock.as_ref().map_or(recorded, |clock| {
            clock.open_offset_ns(tables.boot, recorded)
        })
    }

    fn open_clock(&self) -> Option<(u128, i64)> {
        self.clock
            .as_ref()
            .map(|clock| (clock.boot(), clock.offset_ns()))
    }
}

impl PartialEq for ReadWindow {
    fn eq(&self, other: &Self) -> bool {
        self.kept_from == other.kept_from && self.open_clock() == other.open_clock()
    }
}

/// Recovery after a reboot can raise the newest tick's stamp beyond the run's
/// original offset. Use the same continuous-time distances for every tick in the part.
fn sealed_clock(file: &mut DecodedFile, stamp: u64) -> Result<(), ReadError> {
    let tables = &mut file.tables;
    if let Some(last) = tables.ticks.last() {
        tables.retention_offset_ns = crate::retention::sealed_offset_ns(
            tables.retention_offset_ns,
            last.continuous_ns,
            stamp,
        )?;
    }
    Ok(())
}

/// The wall seconds of wall minute `wall_minute`.
fn minute_seconds(wall_minute: u64) -> Range<u64> {
    let start = wall_minute.strict_mul(MINUTE_SECONDS);
    start..start.strict_add(MINUTE_SECONDS)
}

/// The day directory of wall day `wall_day` in `root`, none where it is gone, refused where a
/// link or a file stands under its name.
fn day_opened(root: &Directory, wall_day: u64) -> Result<Option<Directory>, ReadError> {
    match root.open_real_directory(&date_name(wall_day)) {
        Ok(day) => Ok(Some(day)),
        Err(error) => match error.kind() {
            io::ErrorKind::NotFound => Ok(None),
            io::ErrorKind::InvalidData => Err(ReadError::Refused),
            _ => Err(ReadError::of(&error)),
        },
    }
}

/// Whether the file of the day whose files are `names` may hold an hour that the day has no other
/// file of. A day left with its own file alone lost its hours another way than by the retention
/// period, and the file is all there is of them.
fn days_listed_hours_lacking(names: &[FileName]) -> bool {
    let hours: BTreeSet<u64> = names.iter().filter_map(hour_of).collect();
    let day_file = |name: &FileName| matches!(name, FileName::Day { .. });
    (1..24).contains(&hours.len()) && names.iter().any(day_file)
}

/// The wall hour of the minute or hour file `name`.
fn hour_of(name: &FileName) -> Option<u64> {
    match *name {
        FileName::Minute { wall_minute, .. } => Some(wall_minute / 60), // floors to its hour
        FileName::Hour { wall_hour, .. } => Some(wall_hour),
        FileName::Day { .. } | FileName::Open { .. } => None,
    }
}

/// The wall seconds of wall day `wall_day`.
fn day_seconds(wall_day: u64) -> Range<u64> {
    let start = wall_day.strict_mul(Period::Day.seconds());
    start..start.strict_add(Period::Day.seconds())
}

/// The run and part of the open file `name`.
fn open_part(name: &FileName) -> ([u8; 16], u32) {
    let FileName::Open { run, part, .. } = *name else {
        unreachable!("the open files' listing takes only open files");
    };
    (run, part)
}

/// The minute, run and part of the seconds of `file`.
fn read_opens_file_minute(file: &DecodedFile) -> Minute {
    (file.tables.wall_minute, file.tables.run, file.tables.part)
}

fn read_opens_refused(name: FileName, plan: &Plan, points: &Points) -> OpenPart {
    let FileName::Open {
        minute_of_day,
        run,
        part,
    } = name
    else {
        unreachable!("the open files' listing takes only open files");
    };
    let wall_minute = plan.open_minute(minute_of_day);
    OpenPart {
        name,
        minute: (wall_minute, run, part),
        points: points.refused(&minute_seconds(wall_minute)),
        closed: false,
        folded: points.asked().folds(plan.level()),
        ticks: 0,
        labels: 0,
    }
}
