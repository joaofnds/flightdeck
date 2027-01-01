//! What a dashboard shows, as its description gives it: the reading each graph draws and where
//! each module stands. The one Flightdeck ships is described the same way as any other.
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use gpui::SharedString;
use recording_files::lines::Line;
use recording_files::read::{By, Question};
use recording_files::summary::{measure, measure_named};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::live_board::{COLUMNS, Module, Place, Placed, ROW_LAST, ROWS_MAX};
use crate::live_board_format::Format;
use crate::live_graph_readings::{MacReading, ProcessUnits, measure_units};
use crate::live_projection::ranked_with_table;

/// What a description writes where the Mac's own name of a performance level goes, the fastest
/// first. Macs before the M5 call them performance and efficiency.
const LEVEL_WORDS: [&str; 2] = ["{fastest}", "{slower}"];
/// What stands there on a Mac that names neither, and before the first reading.
pub(crate) const LEVELS_UNNAMED: [&str; 2] = ["Fastest", "Slower"];
/// The most graphs one description gives.
const GRAPHS_MAX: usize = 32;
/// The most graphs a dashboard has, those of the two descriptions Flightdeck ships and its own.
pub(crate) const DASHBOARD_GRAPHS_MAX: usize = 3 * GRAPHS_MAX;
/// The most lines a graph draws, since a person can't follow more that cross.
const LINES_MAX: usize = 3;
/// The most lines a stack of them has, whose layers never cross.
const LAYERS_MAX: usize = 4;
/// The most rows a graph of states has, which stay tall enough to read in a short module.
const STATES_MAX: usize = 5;
/// The most facts the row under a graph has room for.
const FACTS_MAX: usize = 4;
/// The most owners a graph's key names.
const APART_MAX: usize = 8;
/// The reading a graph splits by core.
pub(crate) const CORE_READING: &str = "logical_cpu_percent";
/// The module a description places as it does a graph: the table of Apps.
const TABLE: &str = "apps";
/// The module a description places as it does a graph: where what the Mac used went.
const FLOW: &str = "flow";
/// The module a description places as it does a graph: what stood out in the range.
const HAPPENED: &str = "happened";
const REPEATS: &str = "repeats";
/// The module a description places as it does a graph: the facts of the Mac.
const THIS_MAC: &str = "this-mac";
const SENSORS: &str = "sensors";

/// The graphs a dashboard has and where its modules stand.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Dashboard {
    /// Apart from their places, so that moving a module reads nothing again.
    pub(crate) graphs: Arc<Graphs>,
    /// The same graphs while a process is singled out.
    pub(crate) graphs_by_process: Arc<Graphs>,
    pub(crate) modules: Vec<Placed>,
}

/// The graphs a dashboard has, in the order that gives Apps their colors.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Graphs(Vec<Graph>);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Graph {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) help: Option<String>,
    /// The heading the list of graphs to add gives it, none under the last heading.
    pub(crate) group: Option<String>,
    /// The readings of the row under the graph.
    pub(crate) facts: Vec<NamedReading>,
    pub(crate) drawing: Drawing,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Drawing {
    Lines {
        lines: Vec<NamedReading>,
        stand: Stand,
    },
    Split(Split),
    /// A row for each reading, filled by the state it is in.
    States(Vec<NamedReading>),
    /// A row for each core, as bright as the core was busy.
    Cores,
    /// Why the graph draws nothing, as it says in its place.
    Refused(String),
}

/// How a graph's lines of the whole Mac stand to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stand {
    /// Each from zero, the first the one to read first.
    Apart,
    /// The first of two above zero and the second below it.
    Mirrored,
    /// Each on the one before it, as the parts of one whole.
    Stacked,
}

/// A reading of the whole Mac on a line or in a row of facts.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NamedReading {
    /// None where the Mac names it, as it does its performance levels.
    pub(crate) name: Option<String>,
    pub(crate) reading: MacReading,
}

impl NamedReading {
    /// Whether `other` draws the same reading, or one a reader could not tell from it by name.
    fn repeats(&self, other: &Self) -> bool {
        other.reading.line == self.reading.line || (self.name.is_some() && other.name == self.name)
    }
}

/// A process reading split among those it is of, stacked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Split {
    pub(crate) measure: usize,
    pub(crate) units: ProcessUnits,
    /// What the layers are: Apps, programs or single processes.
    pub(crate) by: By,
    /// What the name of a process's App or program holds, none where every process counts.
    pub(crate) named: Option<String>,
    /// The most its key names, each apart from the sum of the others.
    pub(crate) apart: usize,
    /// What the whole Mac read, which the stack ends at, none where it ends at its layers' sum.
    pub(crate) whole: Option<MacReading>,
}

impl Split {
    /// What the graph asks of the recording for itself, none where the read of the table of Apps
    /// ranks what it draws.
    pub(crate) fn question(&self) -> Option<Question> {
        let ranked = ranked_with_table(measure(self.measure).name);
        if self.by == By::App && self.named.is_none() && ranked {
            return None;
        }

        let every = Question::new(self.by, &[self.measure]);
        Some(match &self.named {
            Some(text) => every.named(text),
            None => every,
        })
    }
}

/// The dashboard Flightdeck ships, with the graphs it places and those it has for the user to add.
pub(crate) fn shipped() -> &'static Dashboard {
    static SHIPPED: LazyLock<Dashboard> = LazyLock::new(|| match Dashboard::shipped() {
        Ok(dashboard) => dashboard,
        Err(error) => unreachable!("the shipped dashboard is described wrong: {error}"),
    });
    &SHIPPED
}

impl Dashboard {
    fn shipped() -> Result<Self, String> {
        let placed = Self::described(include_str!("live_board.json"))?;
        let more = Self::beside(
            placed.graphs.0.clone(),
            include_str!("live_board_more.json"),
        )?;
        assert!(more.modules.is_empty());
        Ok(Self {
            graphs: more.graphs,
            graphs_by_process: more.graphs_by_process,
            modules: placed.modules,
        })
    }

    /// The dashboard `text` describes, which may place the graphs Flightdeck ships by their ids
    /// alone. It keeps those it doesn't place, since the Simple page shows them.
    #[cfg(feature = "automation")]
    pub(crate) fn beside_shipped(text: &str) -> Result<Self, String> {
        Self::beside(shipped().graphs.0.clone(), text)
    }

    /// The dashboard `text` describes. A graph whose description is wrong says so in its place,
    /// and only a description that cannot be laid out is refused whole.
    pub(crate) fn described(text: &str) -> Result<Self, String> {
        Self::beside(Vec::new(), text)
    }

    /// The ids of the graphs that have a module.
    pub(crate) fn placed(&self) -> BTreeSet<String> {
        let charts = self.modules.iter().filter_map(|(module, _)| match module {
            Module::Chart(id) => Some(id.to_string()),
            Module::Apps
            | Module::Parts
            | Module::Answer
            | Module::Flow
            | Module::Happened
            | Module::ThisMac
            | Module::Sensors
            | Module::Repeats => None,
        });
        charts.collect()
    }

    fn beside(mut graphs: Vec<Graph>, text: &str) -> Result<Self, String> {
        let described: DashboardDescribed =
            serde_json::from_str(text).map_err(|error| error.to_string())?;
        if described.graphs.len() > GRAPHS_MAX {
            return Err(format!(
                "A dashboard describes at most {GRAPHS_MAX} graphs."
            ));
        }

        assert!(graphs.len() + described.graphs.len() <= DASHBOARD_GRAPHS_MAX);
        for graph in &described.graphs {
            let graph = Graph::described(graph)?;
            if [TABLE, FLOW, HAPPENED, THIS_MAC, SENSORS, REPEATS].contains(&graph.id.as_str())
                || graphs.iter().any(|other| other.id == graph.id)
            {
                return Err(format!("Two things to show are called {}.", graph.id));
            }
            graphs.push(graph);
        }
        let graphs = Graphs(graphs);
        Ok(Self {
            modules: graphs.arranged_modules(&described.modules)?,
            graphs_by_process: Arc::new(graphs.by_process()),
            graphs: Arc::new(graphs),
        })
    }
}

/// Where `modules` stand, as a description gives it and `Graphs::arranged` reads it back.
pub(crate) fn arrangement(modules: &[Placed]) -> Value {
    let modules = modules.iter().map(|(module, place)| ModuleDescribed {
        show: module_id(module).to_owned(),
        column: place.column,
        row: place.row,
        columns: place.columns,
        rows: place.rows,
    });
    serde_json::json!({"modules": modules.collect::<Vec<_>>()})
}

/// What a description calls `module`.
pub(crate) fn module_id(module: &Module) -> &str {
    match module {
        Module::Chart(id) => id,
        Module::Apps => TABLE,
        Module::Flow => FLOW,
        Module::Happened => HAPPENED,
        Module::ThisMac => THIS_MAC,
        Module::Sensors => SENSORS,
        Module::Repeats => REPEATS,
        Module::Parts | Module::Answer => {
            unreachable!("no description places the Simple page's modules")
        }
    }
}

impl std::ops::Deref for Graphs {
    type Target = [Graph];

    fn deref(&self) -> &[Graph] {
        &self.0
    }
}

impl Graphs {
    /// The graph `id` alone, for what shows it outside a dashboard.
    pub(crate) fn only(&self, id: &str) -> Self {
        Self(self.graph(id).cloned().into_iter().collect())
    }

    /// These graphs, and after them those of `others`.
    pub(crate) fn with(mut self, others: &Self) -> Self {
        self.0.extend_from_slice(&others.0);
        self
    }

    pub(crate) fn graph(&self, id: &str) -> Option<&Graph> {
        self.iter().find(|graph| graph.id == id)
    }

    /// The module a description calls `id`.
    pub(crate) fn module(&self, id: &str) -> Option<Module> {
        match id {
            TABLE => return Some(Module::Apps),
            FLOW => return Some(Module::Flow),
            HAPPENED => return Some(Module::Happened),
            THIS_MAC => return Some(Module::ThisMac),
            SENSORS => return Some(Module::Sensors),
            REPEATS => return Some(Module::Repeats),
            _ => {}
        }
        let graph = self.graph(id)?;
        Some(Module::Chart(SharedString::from(graph.id.clone())))
    }

    /// The modules `described` places, an arrangement of these graphs kept earlier.
    pub(crate) fn arranged(&self, described: &Value) -> Result<Vec<Placed>, String> {
        let described =
            ArrangementDescribed::deserialize(described).map_err(|error| error.to_string())?;
        self.arranged_modules(&described.modules)
    }

    fn arranged_modules(&self, described: &[ModuleDescribed]) -> Result<Vec<Placed>, String> {
        let mut modules: Vec<Placed> = Vec::with_capacity(described.len());
        for module in described {
            let place = module.place()?;
            let Some(shows) = self.module(&module.show) else {
                return Err(format!("No graph is called {}.", module.show));
            };
            // Each module has one place, which also bounds how many there are.
            if modules.iter().any(|(other, _)| *other == shows) {
                return Err(format!("{} has two places.", module.show));
            }
            if modules.iter().any(|(_, other)| other.overlaps(place)) {
                return Err(format!("{} covers another module.", module.show));
            }
            modules.push((shows, place));
        }
        Ok(modules)
    }

    /// The graphs split among Apps, programs or processes, in the order that gives Apps colors.
    pub(crate) fn splits(&self) -> impl Iterator<Item = (&Graph, &Split)> {
        self.iter()
            .filter_map(|graph| Some((graph, graph.split()?)))
    }

    /// These graphs with every App's layer split into its processes, so that one process can be
    /// drawn apart from all others. A graph of the Apps of one name stays as it is, since the
    /// process may be of another.
    fn by_process(&self) -> Self {
        let mut graphs = self.0.clone();
        for graph in &mut graphs {
            if let Drawing::Split(split) = &mut graph.drawing
                && split.by == By::App
                && split.named.is_none()
            {
                split.by = By::Process;
            }
        }
        Self(graphs)
    }

    /// The split the graph `id` draws, none for one of the whole Mac.
    pub(crate) fn split(&self, id: &str) -> Option<&Split> {
        let mut splits = self.splits();
        let (_, split) = splits.find(|(graph, _)| graph.id == id)?;
        Some(split)
    }

    /// The lines the rows of facts read.
    pub(crate) fn fact_lines(&self) -> impl Iterator<Item = Line> {
        let facts = self.iter().flat_map(|graph| &graph.facts);
        facts.map(|fact| fact.reading.line)
    }
}

impl Graph {
    /// How the graph splits a part of the Mac, none for one that splits nothing.
    pub(crate) fn split(&self) -> Option<&Split> {
        match &self.drawing {
            Drawing::Split(split) => Some(split),
            Drawing::Lines { .. } | Drawing::States(_) | Drawing::Cores | Drawing::Refused(_) => {
                None
            }
        }
    }

    /// Whether the graph draws what Flightdeck's own recorder took and nothing of the Mac.
    pub(crate) fn of_recorder(&self) -> bool {
        let Drawing::Lines { lines, .. } = &self.drawing else {
            return false;
        };
        let mut readings = lines.iter().map(|line| line.reading.line);
        readings.all(|line| matches!(line, Line::RecordingCpu | Line::RecordingFootprint))
    }

    fn described(value: &Value) -> Result<Self, String> {
        let Some(id) = value["id"].as_str().filter(|id| !id.is_empty()) else {
            return Err("A graph has no id.".into());
        };
        let refused = |reason: String| Self {
            id: id.to_owned(),
            title: value["title"].as_str().unwrap_or(id).to_owned(),
            help: None,
            group: value["group"].as_str().map(str::to_owned),
            facts: Vec::new(),
            drawing: Drawing::Refused(reason),
        };
        let described = match GraphDescribed::deserialize(value) {
            Ok(described) => described,
            Err(error) => return Ok(refused(error.to_string())),
        };

        let drawn = described.drawing().and_then(|drawing| {
            let facts = described.facts()?;
            Ok((drawing, facts))
        });
        Ok(match drawn {
            Ok((drawing, facts)) => Self {
                id: described.id,
                title: described.title,
                help: described.help,
                group: described.group,
                facts,
                drawing,
            },
            Err(reason) => refused(reason),
        })
    }

    /// The graph's title on a Mac that calls its performance levels `names`, the fastest first.
    pub(crate) fn title_on(&self, names: Option<[&str; 2]>) -> String {
        levels_named(
            &self.title,
            names.unwrap_or(LEVELS_UNNAMED).map(str::to_owned),
        )
    }

    /// The title before anything says what the Mac calls its performance levels, none where it
    /// names one, so that no title changes once they are read.
    pub(crate) fn title_unread(&self) -> Option<&str> {
        let named = LEVEL_WORDS.iter().any(|word| self.title.contains(word));
        (!named).then_some(self.title.as_str())
    }

    /// The graph's help on such a Mac, whose sentences name its cores in the middle.
    pub(crate) fn help_on(&self, names: Option<[&str; 2]>) -> Option<String> {
        let names = names.unwrap_or(LEVELS_UNNAMED).map(str::to_lowercase);
        Some(levels_named(self.help.as_deref()?, names))
    }

    /// How the graph says its readings.
    pub(crate) fn format(&self) -> Format {
        match &self.drawing {
            Drawing::Lines { lines, .. } => lines[0].reading.units.format,
            Drawing::Split(split) => split.units.format(),
            Drawing::Cores => Format::Percent,
            Drawing::States(_) | Drawing::Refused(_) => Format::Count,
        }
    }
}

/// `text`, which a description writes, with the Mac's `names` of its performance levels.
fn levels_named(text: &str, names: [String; 2]) -> String {
    let words = LEVEL_WORDS.into_iter().zip(names);
    words.fold(text.to_owned(), |text, (word, name)| {
        text.replace(word, &name)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DashboardDescribed {
    #[serde(default)]
    graphs: Vec<Value>,
    modules: Vec<ModuleDescribed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArrangementDescribed {
    modules: Vec<ModuleDescribed>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ModuleDescribed {
    /// The id of a graph, `apps` for the table of Apps, or `flow` for where what they used went.
    show: String,
    column: u16,
    row: u16,
    columns: u16,
    rows: u16,
}

impl ModuleDescribed {
    fn place(&self) -> Result<Place, String> {
        let place = Place {
            column: self.column,
            row: self.row,
            columns: self.columns,
            rows: self.rows,
        };
        let across = u32::from(place.column) + u32::from(place.columns);
        let down = u32::from(place.row) + u32::from(place.rows);
        if place.columns == 0 || across > u32::from(COLUMNS) {
            return Err(format!("{} does not fit the {COLUMNS} columns.", self.show));
        }
        if place.rows == 0 || place.rows > ROWS_MAX || down > u32::from(ROW_LAST) {
            return Err(format!(
                "{} takes no rows, more than {ROWS_MAX}, or ends past row {ROW_LAST}.",
                self.show
            ));
        }
        Ok(place)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphDescribed {
    id: String,
    title: String,
    help: Option<String>,
    group: Option<String>,
    /// The one reading the graph draws, of the whole Mac or, where `by` splits it, of processes.
    reading: Option<String>,
    by: Option<ByDescribed>,
    named: Option<String>,
    apart: Option<usize>,
    whole: Option<String>,
    #[serde(default)]
    lines: Vec<LineDescribed>,
    #[serde(default)]
    mirrored: bool,
    #[serde(default)]
    stacked: bool,
    /// Whether each line is a row of the states it was in.
    #[serde(default)]
    states: bool,
    #[serde(default)]
    facts: Vec<LineDescribed>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ByDescribed {
    App,
    Program,
    Process,
    Core,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineDescribed {
    reading: String,
    name: Option<String>,
}

impl GraphDescribed {
    fn drawing(&self) -> Result<Drawing, String> {
        match (&self.reading, self.by, self.lines.as_slice()) {
            (Some(reading), Some(ByDescribed::Core), []) => self.cores_drawn(reading),
            (Some(reading), Some(ByDescribed::App), []) => self.split(reading, By::App),
            (Some(reading), Some(ByDescribed::Program), []) => self.split(reading, By::Executable),
            (Some(reading), Some(ByDescribed::Process), []) => self.split(reading, By::Process),
            (Some(reading), None, []) => {
                let lines = vec![NamedReading {
                    name: Some(self.title.clone()),
                    reading: mac_reading(reading)?,
                }];
                self.lines_drawn(lines)
            }
            (None, None, [_, ..]) => {
                let lines = self.lines.iter().map(LineDescribed::named);
                self.lines_drawn(lines.collect::<Result<_, _>>()?)
            }
            _ => Err("A graph has either one reading or its lines.".into()),
        }
    }

    fn states_drawn(&self, lines: Vec<NamedReading>) -> Result<Drawing, String> {
        if self.mirrored || self.stacked {
            return Err("A graph of states is neither mirrored nor stacked.".into());
        }
        if lines.len() > STATES_MAX {
            return Err(format!("A graph of states has at most {STATES_MAX} rows."));
        }
        for (index, line) in lines.iter().enumerate() {
            let named = self.lines.get(index);
            let name = named.map_or(self.title.as_str(), |line| line.reading.as_str());
            if line.reading.state_row().is_none() {
                return Err(format!("{name} names no states."));
            }
            if lines[..index].iter().any(|other| line.repeats(other)) {
                return Err(format!("{name} repeats a line."));
            }
        }
        Ok(Drawing::States(lines))
    }

    fn lines_drawn(&self, lines: Vec<NamedReading>) -> Result<Drawing, String> {
        if self.apart.is_some() || self.whole.is_some() || self.named.is_some() {
            return Err("Only a graph with a by has a whole, a named or an apart.".into());
        }
        if self.states {
            return self.states_drawn(lines);
        }
        let stand = self.stand()?;
        let lines_max = if stand == Stand::Stacked {
            LAYERS_MAX
        } else {
            LINES_MAX
        };
        if lines.len() > lines_max {
            return Err(format!("A graph draws at most {lines_max} lines."));
        }
        let format = lines[0].reading.units.format;
        for (index, line) in lines.iter().enumerate() {
            let named = &self.lines.get(index);
            let name = named.map_or(self.title.as_str(), |line| line.reading.as_str());
            if line.reading.units.format.names_states() {
                return Err(format!(
                    "{name} is a state, which only a graph of states draws."
                ));
            }
            if line.reading.units.format != format {
                return Err(format!("{name} has another unit than the line before it."));
            }
            if lines[..index].iter().any(|other| line.repeats(other)) {
                return Err(format!("{name} repeats a line."));
            }
        }
        let signed = lines.iter().any(|line| line.reading.signed());
        if stand == Stand::Mirrored && (lines.len() != 2 || signed) {
            return Err("A mirrored graph has two lines, neither below zero.".into());
        }
        if stand == Stand::Stacked && (lines.len() < 2 || signed) {
            return Err("A stacked graph has several lines, none below zero.".into());
        }
        Ok(Drawing::Lines { lines, stand })
    }

    fn stand(&self) -> Result<Stand, String> {
        match (self.mirrored, self.stacked) {
            (false, false) => Ok(Stand::Apart),
            (true, false) => Ok(Stand::Mirrored),
            (false, true) => Ok(Stand::Stacked),
            (true, true) => Err("A graph is mirrored or stacked, not both.".into()),
        }
    }

    fn cores_drawn(&self, reading: &str) -> Result<Drawing, String> {
        if reading != CORE_READING {
            return Err(format!("Only {CORE_READING} has a reading of each core."));
        }
        if self.apart.is_some() || self.whole.is_some() || self.named.is_some() {
            return Err("A graph by core has no whole, named or apart.".into());
        }
        if self.mirrored || self.stacked || self.states {
            return Err("A graph by core has a row for each core and no other form.".into());
        }
        Ok(Drawing::Cores)
    }

    fn split(&self, reading: &str, by: By) -> Result<Drawing, String> {
        let Some(measure) = measure_named(reading) else {
            return Err(format!("No reading of processes is called {reading}."));
        };
        let units = measure_units(measure);
        let whole = self.whole.as_deref().map(mac_reading).transpose()?;
        if whole
            .as_ref()
            .is_some_and(|whole| whole.units.format != units.format())
        {
            return Err(format!(
                "{reading} and the whole Mac's reading differ in unit."
            ));
        }
        if self.named.is_some() && whole.is_some() {
            return Err("A graph of some processes does not add up to the whole Mac.".into());
        }
        if self.named.as_deref() == Some("") {
            return Err("named holds no text.".into());
        }
        let apart = self.apart.unwrap_or(APART_MAX);
        if apart == 0 || apart > APART_MAX {
            return Err(format!("A graph names 1 to {APART_MAX} apart."));
        }
        if self.mirrored {
            return Err("A graph with a by is not mirrored.".into());
        }
        if self.stacked {
            return Err("A graph with a by is stacked already.".into());
        }
        if self.states {
            return Err("A graph with a by draws no states.".into());
        }
        Ok(Drawing::Split(Split {
            measure,
            units,
            by,
            named: self.named.clone(),
            apart,
            whole,
        }))
    }

    fn facts(&self) -> Result<Vec<NamedReading>, String> {
        if self.facts.len() > FACTS_MAX {
            return Err(format!("A graph has at most {FACTS_MAX} facts."));
        }
        self.facts.iter().map(LineDescribed::named).collect()
    }
}

impl LineDescribed {
    fn named(&self) -> Result<NamedReading, String> {
        let reading = mac_reading(&self.reading)?;
        let name = match &self.name {
            Some(name) => Some(name.clone()),
            None if reading.level().is_some() => None,
            None => Some(self.reading.clone()),
        };
        Ok(NamedReading { name, reading })
    }
}

fn mac_reading(name: &str) -> Result<MacReading, String> {
    MacReading::named(name).ok_or_else(|| {
        if measure_named(name).is_some() {
            format!("{name} is a reading of processes, which needs a by.")
        } else {
            format!("No reading is called {name}.")
        }
    })
}

#[cfg(test)]
#[path = "live_graphs_tests.rs"]
mod tests;
