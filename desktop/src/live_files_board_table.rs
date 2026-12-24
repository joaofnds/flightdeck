//! The readings of a board's table of Apps.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{By, OwnerReading, Points, Question, ReadingName};

use super::super::{AppKeyed, app_name, measure_index};
use super::{BoardColors, BoardRanks, files_whole_spans};

/// The measures the table of Apps lists, in the order of its columns.
pub const TABLE_MEASURES: [&str; 4] = ["cpu_ns", "footprint_bytes", "disk_bytes", "energy_nj"];

/// What the programs that did too little to keep apart are called together.
const OTHER_PROGRAMS: &str = "Other programs";
const OTHER_PROCESSES: &str = "Other processes";
/// What stands for the processes macOS refuses, since it gives what they did together and none of
/// them by itself.
const PROCESSES_REFUSED: &str = "Together, not told apart by macOS";

/// The Apps and programs of a board's table: their means over the range shown, or their readings at
/// the second the page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardTable {
    /// The second the readings are of, none for means over the range.
    pub second: Option<u64>,
    /// The wall seconds around `second` the readings are means over, none where they are its own.
    pub span: Option<Range<u64>>,
    pub apps: Vec<BoardApp>,
    /// What ran under each row opened in the table.
    pub opened: BTreeMap<Opened, Vec<BoardApp>>,
    /// Every program, none where the table lists the Apps.
    pub programs: Option<Vec<BoardApp>>,
}

/// What a board's table lists: the Apps or every program, some opened into what ran under them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableListed {
    pub programs: bool,
    /// The one opened last at the end. Those of the list that is not shown stay with it.
    pub opened: Vec<Opened>,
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
    fn by(&self) -> By {
        match self {
            Self::App((KeyKind::Bundle, _)) => By::Executable,
            Self::App(_) | Self::Program { .. } => By::Process,
        }
    }

    fn question(&self) -> Question {
        // A program may run thousands of processes in the range, so a read takes those that did
        // little together.
        let ranked = Question::new(self.by(), &table_measures());
        let ranked = match self.by() {
            By::Process => ranked.biggest(),
            By::App | By::Executable => ranked,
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

    /// Whether it stands in the list of every program.
    fn of_programs(&self) -> bool {
        matches!(self, Self::Program { app: None, .. })
    }

    /// Whether it stands under the row of the App `app`.
    #[must_use]
    pub fn under(&self, app: &AppKeyed) -> bool {
        matches!(self, Self::Program { app: Some(over), .. } if over == app)
    }
}

/// One App or program of a board's table, each reading none where the recording holds none of it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardApp {
    pub key: AppKeyed,
    pub name: String,
    /// The color it has in the board's charts as an App, none where no chart draws it apart.
    pub color: Option<&'static str>,
    pub cores: Option<f64>,
    pub memory_bytes: Option<f64>,
    pub disk_bytes: Option<f64>,
    pub watts: Option<f64>,
    pub processes: Option<f64>,
}

impl TableListed {
    fn every_program() -> Question {
        // Over a long range the programs of a Mac are more than one read may keep, so it takes
        // those that did little together.
        Question::new(By::Executable, &table_measures()).biggest()
    }

    /// The rows opened in the list shown.
    fn opened_shown(&self) -> impl Iterator<Item = &Opened> {
        let opened = self.opened.iter();
        opened.filter(|opened| opened.of_programs() == self.programs)
    }

    /// What the read of the charts asks for the table beside the Apps.
    pub fn questions(&self) -> Vec<Question> {
        let programs = self.programs.then(Self::every_program);
        let opened = self.opened_shown().map(Opened::question);
        programs.into_iter().chain(opened).collect()
    }
}

/// Where the readings of a table come from.
#[derive(Clone, Copy)]
pub(in super::super) enum TableRead<'a> {
    /// The whole spans of these wall seconds.
    Range(&'a Range<u64>),
    /// The span of these wall seconds, for that second of it.
    Span(u64, &'a Range<u64>),
    /// The reading of that second, none where the recording holds none.
    Second(u64, Option<ReadingName>),
}

impl BoardTable {
    /// The table that lists `listed`, whose Apps are `ranks`, without the programs `points` were
    /// not made to ask for.
    pub(in super::super) fn of(
        (points, read): (&Points, TableRead<'_>),
        ranks: Option<&BoardRanks>,
        listed: &TableListed,
        colors: &BoardColors,
    ) -> Result<Self, ReadError> {
        let owners = |question: &Question, by| {
            if !points.asks(question) {
                return Ok(None);
            }
            let ranks = match read {
                TableRead::Second(_, None) => return Ok(Some(Vec::new())),
                TableRead::Second(_, Some(name)) => BoardRanks::each(table_measures(), |measure| {
                    points.ranked_of(question, measure, name)
                }),
                TableRead::Range(shown) | TableRead::Span(_, shown) => {
                    let spans = files_whole_spans(points, shown);
                    BoardRanks::each(table_measures(), |measure| {
                        points.ranked_in(question, measure, spans.clone())
                    })
                }
            };
            ranks.map(|ranks| Some(table_owners(&ranks, colors, by)))
        };
        let programs = if listed.programs {
            owners(&TableListed::every_program(), By::Executable)?
        } else {
            None
        };
        let mut opened = BTreeMap::new();
        for row in listed.opened_shown() {
            if let Some(read) = owners(&row.question(), row.by())? {
                opened.insert(row.clone(), read);
            }
        }
        Ok(Self {
            span: match read {
                TableRead::Range(_) | TableRead::Second(..) => None,
                TableRead::Span(_, span) => Some(span.clone()),
            },
            second: match read {
                TableRead::Range(_) => None,
                TableRead::Second(second, _) | TableRead::Span(second, _) => Some(second),
            },
            apps: ranks.map_or_else(Vec::new, |ranks| table_owners(ranks, colors, By::App)),
            opened,
            programs,
        })
    }
}

fn table_measures() -> Vec<usize> {
    TABLE_MEASURES.map(measure_index).into()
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

/// The owners `ranks` ranks `by`, with the programs or processes it kept together as one.
fn table_owners(ranks: &BoardRanks, colors: &BoardColors, by: By) -> Vec<BoardApp> {
    let mut apps = BTreeMap::<AppKeyed, BoardApp>::new();
    for measure in TABLE_MEASURES {
        let ranked = &ranks.by_measure[&measure_index(measure)];
        let seconds = ranked.seconds().to_f64().filter(|seconds| *seconds > 0.0);
        for owner in ranked.ranked() {
            let name = match (by, owner.kind) {
                // The processes that show no App are no App.
                (By::App, KeyKind::Ungrouped) => continue,
                (By::Executable, KeyKind::Ungrouped) => OTHER_PROGRAMS.into(),
                (By::Process, KeyKind::Ungrouped) => OTHER_PROCESSES.into(),
                (By::Process, _) => match owner.process() {
                    Some(process) => format!("PID {}", process.pid),
                    None => PROCESSES_REFUSED.into(),
                },
                (By::App | By::Executable, kind) => app_name(kind, &owner.key),
            };
            let key = (owner.kind, owner.key.clone());
            let app = apps.entry(key.clone()).or_insert_with(|| BoardApp {
                name,
                color: colors.color((owner.kind, &owner.key)),
                key,
                cores: None,
                memory_bytes: None,
                disk_bytes: None,
                watts: None,
                processes: None,
            });
            let reading = ranked.reading(owner);
            match measure {
                "cpu_ns" => app.cores = reading.value.map(|value| value / 1e9),
                "footprint_bytes" => {
                    app.memory_bytes = seconds.and_then(|seconds| mean(&reading, seconds));
                    app.processes = seconds.and_then(|seconds| processes(&reading, seconds));
                }
                "disk_bytes" => app.disk_bytes = reading.value,
                _ => app.watts = reading.value.map(|value| value / 1e9),
            }
        }
    }
    apps.into_values().collect()
}

fn mean(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    reading.value?;
    Some(reading.sum.to_f64()? / seconds)
}

/// Each second counts every process of the App once, whether its memory could be read or not.
fn processes(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    let counted = reading.known?.checked_add(reading.unknown)?;
    Some(counted.to_f64()? / seconds)
}
