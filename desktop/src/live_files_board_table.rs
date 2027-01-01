//! The readings of a board's table of Apps.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{By, OwnerReading, Points, Question, RankedOwner, ReadingName};

use super::super::super::cpu_count;
use super::super::{AppKeyed, app_name, app_program_name, measure_index};
use super::{BoardColors, BoardRanks, RangeRead, files_whole_spans};
use crate::live_graph_readings::processor_units;

#[path = "live_files_board_starters.rs"]
mod starters;

pub use starters::{BoardStarter, BoardStarters};

/// The measures the table of Apps lists, in the order of its columns.
pub const TABLE_MEASURES: [&str; 5] = [
    "cpu_ns",
    "footprint_bytes",
    "disk_bytes",
    NETWORK_MEASURE,
    "energy_nj",
];
const NETWORK_MEASURE: &str = "network_bytes";

/// The measure that counts the processes of an App, since every process is a member under it and no
/// coalition is, whose processes macOS gives no count of.
pub const PROCESSES_MEASURE: &str = "threads";

/// What the programs that did too little to keep apart are called together.
const OTHER_PROGRAMS: &str = "Other programs";
const OTHER_PROCESSES: &str = "Other processes";
/// The most processes the list of every one keeps apart for each measure, more than a reader
/// scrolls through.
const PROCESSES_APART_MAX: usize = 100;
/// What stands for the processes macOS refuses, since it gives what they did together and none of
/// them by itself.
const PROCESSES_REFUSED: &str = "Together, not told apart by macOS";

/// The Apps, programs or processes of a board's table: their means over the range shown, or their
/// readings at the second the page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardTable {
    /// The second the readings are of, none for means over the range.
    pub second: Option<u64>,
    /// The wall seconds the readings are means over where those are not the range shown, none where
    /// they are.
    pub span: Option<Range<u64>>,
    pub apps: Vec<BoardApp>,
    /// What ran under each row opened in the table.
    pub opened: BTreeMap<Opened, Vec<BoardApp>>,
    /// The wall second the recording keeps the processes under those rows from, where it let go of
    /// some the readings are of: none where it keeps them all.
    pub processes_from: Option<u64>,
    /// Every program or every process, whichever the read asked for, none where it asked for the
    /// Apps alone.
    pub every: Option<(TableList, Vec<BoardApp>)>,
    /// What each App started, none where the read did not ask for it.
    pub starters: Option<BoardStarters>,
}

/// The lists a board's table can show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableList {
    #[default]
    Apps,
    Programs,
    Processes,
}

/// What a board's table lists, the rows of it opened into what ran under them, and what Where it
/// went splits by who started it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableListed {
    pub list: TableList,
    /// The one opened last at the end. Those of the list that is not shown stay with it.
    pub opened: Vec<Opened>,
    /// The measure of what each App started, none where no module tells it.
    pub starters: Option<usize>,
}

/// A row of a board's table that opens into what ran under it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Opened {
    /// Into its programs, or into its processes where the App is one program.
    App(AppKeyed),
    /// Into the processes that ran the program, those of the App alone where it stands under one.
    Program {
        app: Option<AppKeyed>,
        executable: Vec<u8>,
    },
}

impl Opened {
    /// What the rows under it are.
    pub(crate) fn by(&self) -> By {
        match self {
            Self::App((KeyKind::Bundle, _)) => By::Executable,
            Self::App(_) | Self::Program { .. } => By::Process,
        }
    }

    pub fn question(&self) -> Question {
        // A program may run thousands of processes in the range, so a read takes those that did
        // little together.
        let ranked = Question::new(self.by(), &table_measures());
        let ranked = match self.by() {
            By::Process => ranked.biggest(),
            By::App | By::Executable | By::Starter | By::Started => ranked,
        };
        match self {
            Self::App(app) => ranked.of_app(app.clone()),
            Self::Program { app, executable } => {
                let ranked = ranked.running(executable);
                match app {
                    Some(app) => ranked.of_app(app.clone()),
                    None => ranked,
                }
            }
        }
    }

    /// The list it stands in.
    fn list(&self) -> TableList {
        match self {
            Self::Program { app: None, .. } => TableList::Programs,
            Self::App(_) | Self::Program { .. } => TableList::Apps,
        }
    }

    /// What the row under it that reads `owner` is called.
    fn name_under(&self, owner: &RankedOwner) -> String {
        match (self, owner.kind) {
            (Self::App((KeyKind::Bundle, _)), KeyKind::Ungrouped) => OTHER_PROGRAMS.into(),
            (Self::App((KeyKind::Bundle, app)), kind) => {
                app_program_name(&app_name(KeyKind::Bundle, app), app_name(kind, &owner.key))
            }
            (Self::App(_) | Self::Program { .. }, KeyKind::Ungrouped) => OTHER_PROCESSES.into(),
            (Self::App(_) | Self::Program { .. }, _) => owner.process().map_or_else(
                || PROCESSES_REFUSED.into(),
                |process| process_name(process.pid),
            ),
        }
    }

    /// Whether it stands under the row of the App `app`.
    #[must_use]
    pub fn under(&self, app: &AppKeyed) -> bool {
        matches!(self, Self::Program { app: Some(over), .. } if over == app)
    }
}

/// One App, program or process of a board's table, each reading none where the recording holds none
/// of it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardApp {
    pub key: AppKeyed,
    pub name: String,
    /// The color it has in the board's charts as an App, none where no chart draws it apart.
    pub color: Option<&'static str>,
    /// The part of the whole processor it used, in percent.
    pub processor_percent: Option<f64>,
    pub memory_bytes: Option<f64>,
    pub disk_bytes: Option<f64>,
    /// What it received and sent, where the recording holds less than all of the time the table is
    /// of by App, as the least it can have been.
    pub network_bytes: Option<f64>,
    pub watts: Option<f64>,
    pub processes: Option<f64>,
    /// The PID of a process, none for any other owner.
    pub pid: Option<i32>,
}

impl BoardApp {
    /// What `owners` read together, each reading none where none of them has it.
    pub fn together(name: String, owners: &[&Self]) -> Self {
        let mut together = Self {
            key: (KeyKind::Ungrouped, Vec::new()),
            name,
            color: None,
            processor_percent: None,
            memory_bytes: None,
            disk_bytes: None,
            network_bytes: None,
            watts: None,
            processes: None,
            pid: None,
        };
        let add = |sum: &mut Option<f64>, reading: Option<f64>| {
            if let Some(reading) = reading {
                *sum = Some(sum.unwrap_or(0.0) + reading);
            }
        };
        for owner in owners {
            add(&mut together.processor_percent, owner.processor_percent);
            add(&mut together.memory_bytes, owner.memory_bytes);
            add(&mut together.disk_bytes, owner.disk_bytes);
            add(&mut together.network_bytes, owner.network_bytes);
            add(&mut together.watts, owner.watts);
            add(&mut together.processes, owner.processes);
        }
        together
    }

    /// Its reading of each of `TABLE_MEASURES`.
    fn readings(&self) -> [Option<f64>; TABLE_MEASURES.len()] {
        [
            self.processor_percent,
            self.memory_bytes,
            self.disk_bytes,
            self.network_bytes,
            self.watts,
        ]
    }
}

impl TableList {
    /// What a read asks for the list, none for the Apps, which every read of a board ranks.
    pub fn question(self) -> Option<Question> {
        let by = match self {
            Self::Apps => return None,
            Self::Programs => By::Executable,
            Self::Processes => By::Process,
        };
        // Over a long range a Mac runs more of them than one read may keep, so it takes those that
        // did little together.
        Some(Question::new(by, &table_measures()).biggest())
    }

    /// What a read of `second` alone asks for the list, none for the Apps. No read but that of
    /// every process keeps it to one second, since the pointer moves on to the next.
    pub fn question_at(self, second: u64) -> Option<Question> {
        let question = self.question()?;
        Some(match self {
            Self::Processes => question.within(second..second + 1),
            Self::Apps | Self::Programs => question,
        })
    }

    /// The `owners` the list keeps apart. A quarter of an hour can run thousands of processes, too
    /// many to sort at each redraw, so of those it keeps the ones that read most of something and
    /// the one the graphs follow, and the others together.
    fn kept(self, owners: Vec<BoardApp>) -> Vec<BoardApp> {
        if self != Self::Processes {
            return owners;
        }
        let mut apart = biggest_of_each(&owners);
        let followed = owners.iter().position(|owner| owner.color.is_some());
        apart.extend(followed);
        if apart.len() == owners.len() {
            return owners;
        }

        let (kept, others): (Vec<_>, Vec<_>) = owners
            .into_iter()
            .enumerate()
            .partition(|(index, _)| apart.contains(index));
        let others: Vec<&BoardApp> = others.iter().map(|(_, other)| other).collect();
        let together = BoardApp::together(OTHER_PROCESSES.into(), &others);
        let kept = kept.into_iter().map(|(_, owner)| owner);
        kept.chain([together]).collect()
    }

    /// What the list calls `owner`, none for one it leaves out.
    fn name(self, owner: &RankedOwner) -> Option<String> {
        if owner.kind == KeyKind::Ungrouped {
            return match self {
                // The processes that show no App are no App.
                Self::Apps => None,
                Self::Programs => Some(OTHER_PROGRAMS.into()),
                Self::Processes => Some(OTHER_PROCESSES.into()),
            };
        }
        let Some(process) = owner.process() else {
            return Some(app_name(owner.kind, &owner.key));
        };
        Some(if process.executable_name.is_empty() {
            process_name(process.pid)
        } else {
            app_name(KeyKind::Executable, process.executable_name)
        })
    }
}

impl TableListed {
    pub(in super::super) fn every_process() -> Self {
        Self {
            list: TableList::Processes,
            ..Self::default()
        }
    }

    /// Whether a read that took this holds everything `asked` asks for.
    pub fn serves(&self, asked: &Self) -> bool {
        self.list == asked.list
            && self.opened == asked.opened
            && asked
                .starters
                .is_none_or(|measure| self.starters == Some(measure))
    }

    /// The rows opened in the list shown.
    pub fn opened_shown(&self) -> impl Iterator<Item = &Opened> {
        let opened = self.opened.iter();
        opened.filter(|opened| opened.list() == self.list)
    }

    /// What the read of the charts asks for the table beside the Apps. Every process takes a read
    /// of its own.
    pub fn questions(&self) -> Vec<Question> {
        let every = match self.list {
            TableList::Processes => None,
            list => list.question(),
        };
        let opened = self.opened_shown().map(Opened::question);
        let starters = self.starters.into_iter().flat_map(starters::questions);
        every.into_iter().chain(opened).chain(starters).collect()
    }
}

/// Where the readings of a table come from.
#[derive(Clone, Copy)]
pub(in super::super) enum TableRead<'a> {
    /// Those of the range.
    Range(RangeRead<'a>),
    /// Every span read, which cover these wall seconds where they are not those of the range.
    Read(Option<&'a Range<u64>>),
    /// The span of these wall seconds, for that second of it.
    Span(u64, &'a Range<u64>),
    /// The reading of that second, none where the recording holds none.
    Second(u64, Option<ReadingName>),
}

impl BoardTable {
    /// What `list` lists, none where the read did not ask for it.
    #[must_use]
    pub fn owners(&self, list: TableList) -> Option<&[BoardApp]> {
        match &self.every {
            _ if list == TableList::Apps => Some(&self.apps),
            Some((every, owners)) if *every == list => Some(owners),
            _ => None,
        }
    }

    /// The table that lists `listed`, whose Apps are `ranks`, without the owners `points` were not
    /// made to ask for.
    pub(in super::super) fn of(
        (points, read): (&Points, TableRead<'_>),
        ranks: Option<&BoardRanks>,
        listed: &TableListed,
        colors: &BoardColors,
    ) -> Result<Self, ReadError> {
        let owners = TableOwners {
            points,
            read,
            cores: cpu_count(points),
            colors,
        };
        let question = match read {
            TableRead::Second(second, _) => listed.list.question_at(second),
            TableRead::Range(_) | TableRead::Read(_) | TableRead::Span(..) => {
                listed.list.question()
            }
        };
        let every = match question {
            Some(question) => owners.of(&question, &|owner| listed.list.name(owner))?,
            None => None,
        };
        let mut opened = BTreeMap::new();
        for row in listed.opened_shown() {
            if let Some(read) = owners.of(&row.question(), &|owner| Some(row.name_under(owner)))? {
                opened.insert(row.clone(), read);
            }
        }
        let starters = match listed.starters {
            Some(measure) => BoardStarters::of(measure, &owners)?,
            None => None,
        };
        Ok(Self {
            span: match read {
                TableRead::Range(_) | TableRead::Second(..) => None,
                TableRead::Read(span) => span.cloned(),
                TableRead::Span(_, span) => Some(span.clone()),
            },
            second: match read {
                TableRead::Range(_) | TableRead::Read(_) => None,
                TableRead::Second(second, _) | TableRead::Span(second, _) => Some(second),
            },
            apps: ranks.map_or_else(Vec::new, |ranks| {
                owners.listed(ranks, &|owner| TableList::Apps.name(owner))
            }),
            opened,
            processes_from: match read {
                TableRead::Second(..) => None,
                TableRead::Range(read) => points.let_go_until(read.shown),
                TableRead::Span(_, span) | TableRead::Read(Some(span)) => points.let_go_until(span),
                TableRead::Read(None) => points.let_go_until(&(0..u64::MAX)),
            },
            every: every.map(|every| (listed.list, listed.list.kept(every))),
            starters,
        })
    }
}

/// What a table's owners come from and look like.
struct TableOwners<'a> {
    points: &'a Points,
    read: TableRead<'a>,
    cores: Option<u64>,
    colors: &'a BoardColors,
}

impl TableOwners<'_> {
    /// Those that answer `question`, each called what `name` calls it, without those it gives no
    /// name. None where the points were not made to ask it.
    fn of(
        &self,
        question: &Question,
        name: &dyn Fn(&RankedOwner) -> Option<String>,
    ) -> Result<Option<Vec<BoardApp>>, ReadError> {
        self.under(table_measures(), question, name)
    }

    /// The same under `measures` alone, each other reading none.
    fn under(
        &self,
        measures: Vec<usize>,
        question: &Question,
        name: &dyn Fn(&RankedOwner) -> Option<String>,
    ) -> Result<Option<Vec<BoardApp>>, ReadError> {
        let points = self.points;
        if !points.asks(question) {
            return Ok(None);
        }
        let ranks = match self.read {
            TableRead::Second(_, None) => return Ok(Some(Vec::new())),
            TableRead::Second(_, Some(name)) => BoardRanks::each(measures, |measure| {
                points.ranked_of(question, measure, name)
            }),
            TableRead::Read(_) => {
                BoardRanks::each(measures, |measure| points.ranked(question, measure))
            }
            TableRead::Range(read) => {
                BoardRanks::each(measures, |measure| read.ranked(question, measure))
            }
            TableRead::Span(_, shown) => {
                let spans = files_whole_spans(points, shown);
                BoardRanks::each(measures, |measure| {
                    points.ranked_in(question, measure, spans.clone())
                })
            }
        };
        Ok(Some(self.listed(&ranks?, name)))
    }

    fn listed(
        &self,
        ranks: &BoardRanks,
        name: &dyn Fn(&RankedOwner) -> Option<String>,
    ) -> Vec<BoardApp> {
        table_owners((ranks, self.cores), self.colors, name)
    }
}

fn table_measures() -> Vec<usize> {
    let listed = TABLE_MEASURES.into_iter().chain([PROCESSES_MEASURE]);
    listed.map(measure_index).collect()
}

/// The Apps of the span of wall seconds `span` ranked under each measure of the table.
pub(in super::super) fn table_ranks_in(
    points: &Points,
    span: &Range<u64>,
) -> Result<BoardRanks, ReadError> {
    BoardRanks::each(table_measures(), |measure| {
        points.ranked_apps_in(measure, span.clone())
    })
}

/// The Apps of the reading `name` ranked under each measure of the table.
pub(in super::super) fn table_ranks_at(
    points: &Points,
    name: ReadingName,
) -> Result<BoardRanks, ReadError> {
    BoardRanks::each(table_measures(), |measure| {
        points.ranked_apps_of(measure, name)
    })
}

/// The places in `owners` of the processes that read most under each measure of the table.
fn biggest_of_each(owners: &[BoardApp]) -> BTreeSet<usize> {
    let mut biggest = BTreeSet::new();
    for measure in 0..TABLE_MEASURES.len() {
        let read = owners.iter().enumerate();
        let read = read.filter(|(_, owner)| owner.key.0 != KeyKind::Ungrouped);
        let mut read: Vec<(f64, usize)> = read
            .filter_map(|(index, owner)| Some((owner.readings()[measure]?, index)))
            .collect();
        read.sort_by(|(left, _), (right, _)| right.total_cmp(left));
        read.truncate(PROCESSES_APART_MAX);
        biggest.extend(read.into_iter().map(|(_, index)| index));
    }
    biggest
}

fn process_name(pid: i32) -> String {
    format!("PID {pid}")
}

/// The owners `ranks` ranks on a Mac with `cores` cores, each called what `name` calls it, without
/// those it gives no name.
fn table_owners(
    (ranks, cores): (&BoardRanks, Option<u64>),
    colors: &BoardColors,
    name: &dyn Fn(&RankedOwner) -> Option<String>,
) -> Vec<BoardApp> {
    let percent_ns = processor_units(cores).map(|units| f64::from(units.divisor));
    let mut apps = BTreeMap::<AppKeyed, BoardApp>::new();
    for measure in TABLE_MEASURES.into_iter().chain([PROCESSES_MEASURE]) {
        let Some(ranked) = ranks.by_measure.get(&measure_index(measure)) else {
            continue;
        };
        let seconds = ranked.seconds().to_f64().filter(|seconds| *seconds > 0.0);
        for owner in ranked.ranked() {
            let Some(name) = name(owner) else {
                continue;
            };
            let key = (owner.kind, owner.key.clone());
            let app = apps.entry(key.clone()).or_insert_with(|| BoardApp {
                name,
                color: colors.color((owner.kind, &owner.key)),
                key,
                processor_percent: None,
                memory_bytes: None,
                disk_bytes: None,
                network_bytes: None,
                watts: None,
                processes: None,
                pid: owner.process().map(|process| process.pid),
            });
            let reading = ranked.reading(owner);
            match measure {
                "cpu_ns" => {
                    app.processor_percent = reading.value.zip(percent_ns).map(|(ns, one)| ns / one);
                }
                "footprint_bytes" => {
                    app.memory_bytes = seconds.and_then(|seconds| memory(&reading, seconds));
                }
                PROCESSES_MEASURE => {
                    app.processes = seconds.and_then(|seconds| processes(&reading, seconds));
                }
                "disk_bytes" => app.disk_bytes = reading.value,
                NETWORK_MEASURE => app.network_bytes = network(&reading, ranked.elapsed_ns()),
                _ => app.watts = reading.value.map(|value| value / 1e9),
            }
        }
    }
    apps.into_values().collect()
}

/// The memory the App held on average over `seconds`. None where the readings give none, as where
/// each of its processes had exited by the tick that read it, which then holds nothing and says
/// nothing of what it held while it ran.
fn memory(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    reading.value.filter(|highest| *highest > 0.0)?;
    Some(reading.sum.to_f64()? / seconds)
}

/// What the App received and sent a second over the whole `elapsed_ns`, none where nobody read any
/// of it. Minutes Flightdeck 0.8.33 and before recorded say nothing of it. A mean over the others
/// alone would stand beside the whole Mac's over all of them, and could pass it.
fn network(reading: &OwnerReading, elapsed_ns: u64) -> Option<f64> {
    reading.value?;
    let seconds = elapsed_ns.to_f64().filter(|elapsed| *elapsed > 0.0)? / 1e9;
    Some(reading.sum.to_f64()? / seconds)
}

/// Each second counts every process of the App once, whether its threads could be read or not.
fn processes(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    let counted = reading.known?.checked_add(reading.unknown)?;
    Some(counted.to_f64()? / seconds)
}

#[cfg(test)]
#[path = "live_files_board_table_tests.rs"]
mod tests;
