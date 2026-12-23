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

/// The Apps and programs of a board's table: their means over the range shown, or their readings at
/// the second the page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardTable {
    /// The second the readings are of, none for means over the range.
    pub second: Option<u64>,
    pub apps: Vec<BoardApp>,
    /// The programs of the Apps opened in the table, by the App's key.
    pub opened: BTreeMap<AppKeyed, Vec<BoardApp>>,
    /// Every program, none where the table lists the Apps.
    pub programs: Option<Vec<BoardApp>>,
}

/// What a board's table lists: the Apps, some opened into their programs, or every program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableListed {
    pub programs: bool,
    /// The one opened last at the end. They stay while the table lists every program.
    pub opened: Vec<AppKeyed>,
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

    fn programs_of(app: &AppKeyed) -> Question {
        Question::new(By::Executable, &table_measures()).of_app(app.clone())
    }

    /// What the read of the charts asks for the table beside the Apps.
    pub fn questions(&self) -> Vec<Question> {
        if self.programs {
            return vec![Self::every_program()];
        }
        self.opened.iter().map(Self::programs_of).collect()
    }
}

/// Where the readings of a table come from.
#[derive(Clone, Copy)]
pub(in super::super) enum TableRead<'a> {
    /// The whole spans of these wall seconds.
    Range(&'a Range<u64>),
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
        let owners = |question: &Question| {
            if !points.asks(question) {
                return Ok(None);
            }
            let ranks = match read {
                TableRead::Second(_, None) => return Ok(Some(Vec::new())),
                TableRead::Second(_, Some(name)) => BoardRanks::each(table_measures(), |measure| {
                    points.ranked_of(question, measure, name)
                }),
                TableRead::Range(shown) => {
                    let spans = files_whole_spans(points, shown);
                    BoardRanks::each(table_measures(), |measure| {
                        points.ranked_in(question, measure, spans.clone())
                    })
                }
            };
            ranks.map(|ranks| Some(table_owners(&ranks, colors, listed.programs)))
        };
        let mut opened = BTreeMap::new();
        let mut programs = None;
        if listed.programs {
            programs = owners(&TableListed::every_program())?;
        } else {
            for app in &listed.opened {
                if let Some(read) = owners(&TableListed::programs_of(app))? {
                    opened.insert(app.clone(), read);
                }
            }
        }
        Ok(Self {
            second: match read {
                TableRead::Range(_) => None,
                TableRead::Second(second, _) => Some(second),
            },
            apps: ranks.map_or_else(Vec::new, |ranks| table_owners(ranks, colors, false)),
            opened,
            programs,
        })
    }
}

fn table_measures() -> Vec<usize> {
    TABLE_MEASURES.map(measure_index).into()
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

/// The owners `ranks` ranks, with those it kept together as one where it is to show `others`.
fn table_owners(ranks: &BoardRanks, colors: &BoardColors, others: bool) -> Vec<BoardApp> {
    let mut apps = BTreeMap::<AppKeyed, BoardApp>::new();
    for measure in TABLE_MEASURES {
        let ranked = &ranks.by_measure[&measure_index(measure)];
        let seconds = ranked.seconds().to_f64().filter(|seconds| *seconds > 0.0);
        for owner in ranked.ranked() {
            let name = match owner.kind {
                // The processes that show no App are no App.
                KeyKind::Ungrouped if !others => continue,
                KeyKind::Ungrouped => OTHER_PROGRAMS.into(),
                kind => app_name(kind, &owner.key),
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
