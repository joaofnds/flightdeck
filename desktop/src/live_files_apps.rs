//! What the charts by owner draw, those of Apps, programs or single processes: each that led the
//! chart's range on a line of its own, and the others together.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{
    By, Evidence, OwnerHigh, OwnerLine, OwnerPoints, Points, Question, RankedOwners, ReadingName,
};
use recording_files::summary::{MEASURES, measure};

use super::super::{
    Coordinates, Domain, Observations, Panel, Reading, Specification, empty_panel, panels_panel,
};
use super::{FilesPoints, Shown, files_spans_over, files_whole_spans};
use crate::live_graphs::Graphs;

#[path = "live_files_board.rs"]
mod board;
#[path = "live_files_peaks.rs"]
mod peaks;

pub(super) use board::board_total_lines;
pub use board::{
    BoardApp, BoardAsked, BoardLeaders, BoardRanks, BoardStarter, BoardStarters, BoardTable,
    CHART_LINES_MAX, COLORS_KEPT_BYTES_MAX, ColorsKept, LineRanged, Opened, PROCESSES_MEASURE,
    PacedRange, REST_OF_MAC, RangePace, RangeRead, SizesKept, StackRoom, TableList, TableListed,
    WholeRanged, app_measures, board_asks, board_leader, board_ranked, board_rankings, owner_name,
    ranked_with_table,
};
use board::{TableRead, table_ranks_at, table_ranks_in};
/// An App as the files key it.
pub type AppKeyed = (KeyKind, Vec<u8>);

/// The place in `MEASURES` of the measure named `name`.
#[must_use]
pub fn measure_index(name: &str) -> usize {
    let Some(index) = MEASURES.iter().position(|measure| measure.name == name) else {
        unreachable!("the files keep no {name} measure");
    };
    index
}

/// Which of the owners a page's points rank a chart draws.
#[derive(Clone)]
enum Owners {
    /// The Apps.
    Apps,
    /// Those the chart asks for itself.
    Asked(Question),
}

impl Owners {
    /// What `drawn` and the others of `points` read under `measure`.
    fn points(
        &self,
        points: &Points,
        measure: usize,
        drawn: &[AppKeyed],
    ) -> Result<OwnerPoints, ReadError> {
        match self {
            Self::Apps => points.app_points(measure, drawn),
            Self::Asked(question) => points.owner_points(question, measure, drawn),
        }
    }

    /// The owners of the reading `name` of `points` under `measure`.
    fn ranked_of(
        &self,
        points: &Points,
        measure: usize,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        match self {
            Self::Apps => points.ranked_apps_of(measure, name),
            Self::Asked(question) => points.ranked_of(question, measure, name),
        }
    }

    /// What each of `drawn` read under `measure` in its highest second of wall seconds `seconds` of
    /// `points`, none for one whose highest they do not keep.
    fn highs_in(
        &self,
        points: &Points,
        measure: usize,
        (drawn, seconds): (&[AppKeyed], Range<u64>),
    ) -> Result<Vec<Option<OwnerHigh>>, ReadError> {
        match self {
            Self::Apps => points.app_highs_in(measure, drawn, seconds),
            Self::Asked(question) => points.highs_in(question, measure, drawn, seconds),
        }
    }
}

/// What a chart by owner draws: its lines and the points of the owners under each measure it
/// draws. An owner's line is keyed by its measure's name, on the channel of its place among the
/// owners drawn, or on none for the others and for everyone together, which stands on no line
/// below it.
pub struct OwnersDrawn {
    specification: Specification,
    owners: Owners,
    /// Owner keys in channel order, shared by the trend and exact lookup.
    keys: Vec<(KeyKind, Vec<u8>)>,
    /// The number in `recording_files::summary::measure` of each measure it draws the owners by,
    /// none where the read took no owner, as for a chart out of view.
    measures: Vec<usize>,
    /// What the owners read under each of `measures`, none once the chart let go of it.
    points: Vec<OwnerPoints>,
}

/// The colors the board's charts share, so a change to one cannot take another's.
#[derive(Clone, Default)]
pub struct AppColors {
    board: board::BoardColors,
}

impl AppColors {
    /// Whether `kept` holds the colors the board's Apps have.
    pub fn board_kept_is(&self, kept: &ColorsKept) -> bool {
        self.board.kept_is(kept)
    }

    /// The colors the board's Apps had first, for the next run to give them again.
    pub fn board_kept(&self) -> ColorsKept {
        self.board.kept()
    }

    /// How large the board's Apps were, for the next run to know them by.
    pub fn board_kept_sizes(&self) -> SizesKept {
        self.board.kept_sizes()
    }

    /// The colors of charts that drew nothing yet, with each App of `colors` to have its own, as
    /// large as `sizes` has it.
    #[must_use]
    pub fn of_kept(colors: &ColorsKept, sizes: &SizesKept) -> Self {
        Self {
            board: board::BoardColors::of_kept(colors, sizes),
        }
    }

    /// The colors of another board, over this recording or another, whose Apps have those they have
    /// on this one from here on.
    #[must_use]
    pub fn elsewhere(&self) -> Self {
        Self {
            board: self.board.elsewhere(),
        }
    }

    /// The board's stacked charts of `points`, whose biggest are `leaders`.
    pub fn board_apps(
        &mut self,
        graphs: &Graphs,
        points: &Points,
        leaders: BoardLeaders<'_>,
        visible: Shown<'_>,
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        board::board_apps(graphs, points, leaders, visible, &mut self.board)
    }

    /// The App the board's charts draw apart from every other, none where they draw several.
    pub fn board_singled(&self) -> Option<&AppKeyed> {
        self.board.singled()
    }

    pub fn board_single_out(&mut self, app: Option<AppKeyed>) {
        self.board.single_out(app);
    }

    /// The color the board's charts draw `app` in, none where they draw it among the others.
    pub fn board_color(&self, (kind, key): &AppKeyed) -> Option<&'static str> {
        self.board.color((*kind, key))
    }

    /// The color `app` has in every graph, also while they draw another alone, none where no graph
    /// or list gave it one.
    pub fn board_color_own(&self, (kind, key): &AppKeyed) -> Option<&'static str> {
        self.board.color_own((*kind, key))
    }

    /// Gives each App of `stacks` that has no color one apart from those beside it, each with the
    /// share of its stack it takes.
    pub fn board_give(&self, stacks: &[Vec<(AppKeyed, f64)>]) {
        self.board.give(stacks);
    }

    /// The App of the layer `layer` of the board's stacked chart `chart`, counted from the lowest,
    /// none for a layer that is of no single one.
    pub fn board_app_at(&self, chart: &str, layer: usize) -> Option<&AppKeyed> {
        self.board.app_at(chart, layer)
    }

    /// Those the board's stacked charts drew last, at the seconds of `points`.
    pub fn board_apps_beside(
        &self,
        graphs: &Graphs,
        points: &Points,
        shown: (Shown<'_>, &BoardAsked),
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        board::board_apps_beside(graphs, points, shown, &self.board)
    }

    /// The same charts over `points`, whose questions `apps` took the Apps alone that
    /// `apps_questions` found drawn.
    pub fn board_apps_finer(
        &self,
        graphs: &Graphs,
        points: &Points,
        shown: (Shown<'_>, &BoardAsked),
        apps: &AppsQuestions,
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        board::board_apps_of(graphs, (points, apps), shown, &self.board)
    }

    /// The means over the range of `read` of what a board's table lists, its Apps as `ranks` holds
    /// them, in the colors the board's charts give them.
    pub fn board_table(
        &self,
        ranks: &BoardRanks,
        read: RangeRead<'_>,
        listed: &TableListed,
    ) -> Result<BoardTable, ReadError> {
        let read = (read.points, TableRead::Range(read));
        BoardTable::of(read, Some(ranks), listed, &self.board)
    }

    /// The means of every process, which `points` hold alone. `span` is the wall seconds their
    /// spans cover where those are not the range shown.
    pub fn process_table(
        &self,
        points: &Points,
        span: Option<&Range<u64>>,
    ) -> Result<BoardTable, ReadError> {
        let read = (points, TableRead::Read(span));
        BoardTable::of(read, None, &TableListed::every_process(), &self.board)
    }

    /// The readings of every process at one second, which `points` hold alone.
    pub fn process_table_at(
        &self,
        points: &Points,
        (second, name): (u64, Option<ReadingName>),
    ) -> Result<BoardTable, ReadError> {
        let read = (points, TableRead::Second(second, name));
        BoardTable::of(read, None, &TableListed::every_process(), &self.board)
    }

    /// The means over the point of `points` at wall seconds `span` of what a board's table lists,
    /// as `board_table` colors them, for the second within it the user points at.
    pub fn board_table_span(
        &self,
        points: &Points,
        (second, span): (u64, &Range<u64>),
        listed: &TableListed,
    ) -> Result<BoardTable, ReadError> {
        let ranks = table_ranks_in(points, span)?;
        let read = (points, TableRead::Span(second, span));
        BoardTable::of(read, Some(&ranks), listed, &self.board)
    }

    /// The readings at one second of what a board's table lists, as `board_table` colors them. The
    /// Apps' are of `points`, and the programs' of `asked`.
    pub fn board_table_at(
        &self,
        (points, asked): (&Points, &Points),
        (second, name): (u64, Option<ReadingName>),
        listed: &TableListed,
    ) -> Result<BoardTable, ReadError> {
        let ranks = name.map(|name| table_ranks_at(points, name)).transpose()?;
        let read = (asked, TableRead::Second(second, name));
        BoardTable::of(read, ranks.as_ref(), listed, &self.board)
    }
}

/// What a read asks for the graphs' Apps alone, by the measure it takes them under.
pub type AppsQuestions = BTreeMap<usize, Question>;

/// The questions that take the Apps `drawn` draws apart alone, where the page ranked them all: one
/// for each measure it draws them by, of the Apps it draws by that one. An App that shows in the
/// memory graph alone is thus read under no other measure.
#[must_use]
pub fn apps_questions(drawn: &[OwnersDrawn]) -> AppsQuestions {
    let mut apps: BTreeMap<usize, BTreeSet<&AppKeyed>> = BTreeMap::new();
    let by_app = drawn
        .iter()
        .filter(|chart| matches!(chart.owners, Owners::Apps));
    for chart in by_app {
        for &measure in &chart.measures {
            apps.entry(measure).or_default().extend(&chart.keys);
        }
    }
    let questions = apps.into_iter().map(|(measure, apps)| {
        let apps: Vec<AppKeyed> = apps.into_iter().cloned().collect();
        (measure, Question::new(By::App, &[measure]).apart(&apps))
    });
    questions.collect()
}

/// The name of an owner's line named `name`, numbered from 2 where `taken`, which takes at most
/// `taken_count` names, says another line of the chart takes it. Two owners, or an owner and Other
/// or a line of the whole Mac, can share a name, and a chart tells its lines apart by name when it
/// hides one, reads one out or draws one.
pub(super) fn owner_line_name(
    name: String,
    taken_count: usize,
    taken: impl Fn(&str) -> bool,
) -> String {
    if !taken(&name) {
        return name;
    }

    // `name` is one of the names taken, so one of these `taken_count` numbers is free.
    for number in 2..=taken_count + 1 {
        let numbered = format!("{name} ({number})");
        if !taken(&numbered) {
            return numbered;
        }
    }
    unreachable!("{taken_count} names cannot take {name} and its next {taken_count} numbers")
}

/// Asserts that no two of `lines` share a name, since a chart tells its lines apart by name.
fn line_names_assert_apart(lines: &[Reading]) {
    for (index, line) in lines.iter().enumerate() {
        let earlier = &lines[..index];
        assert!(
            earlier.iter().all(|other| other.name != line.name),
            "two lines are named {}",
            line.name
        );
    }
}

/// Tells the points at which the process singled out was not running from those that gave a chart
/// no reading of it. A process that has exited by the tick that finds it gives its work and no
/// memory, so only the charts together say that it ran. The charts of `panels`, which `drawn`
/// describe, stand on the same points.
pub(super) fn process_unread_mark(drawn: &[OwnersDrawn], panels: &mut [Panel]) {
    assert_eq!(drawn.len(), panels.len());
    let alone = drawn.iter().zip(panels);
    let alone = alone.filter(|(drawn, _)| drawn.process_alone());
    let mut lines: Vec<_> = alone.flat_map(|(_, panel)| &mut panel.lines).collect();
    let mut ran = BTreeSet::new();
    for line in &lines {
        let read = line.values.iter().enumerate();
        ran.extend(read.filter_map(|(index, value)| value.is_some().then_some(index)));
    }

    for line in &mut lines {
        line.absent.retain(|index| !ran.contains(index));
        let values = &line.values;
        let unread = ran.iter().copied();
        let unread = unread.filter(|index| values.get(*index).is_some_and(Option::is_none));
        line.unread = unread.collect();
    }
}

impl OwnersDrawn {
    /// Whether a read took the owners it draws.
    pub fn taken(&self) -> bool {
        !self.measures.is_empty()
    }

    /// The chart with its lines and no readings.
    pub(super) fn empty_panel(&self) -> Result<Panel, String> {
        line_names_assert_apart(&self.specification.lines);
        let mut panel = empty_panel(&self.specification)?;
        self.own_put(&mut panel);
        Ok(panel)
    }

    /// Whether the chart draws readings among the `shown` ones.
    pub(super) fn draws(&self, shown: Shown<'_>) -> bool {
        !self.measures.is_empty() && shown.shows(&self.specification.id)
    }

    /// The chart over `domain`, at the places `coordinates` give `drawn`, the points the page's
    /// charts of the whole Mac draw, where the `shown` charts hold it.
    pub(super) fn panel(
        &self,
        domain: &Domain,
        drawn: &FilesPoints<'_>,
        coordinates: &Coordinates,
        shown: Shown<'_>,
    ) -> Result<Panel, String> {
        if !self.draws(shown) {
            return self.empty_panel();
        }

        line_names_assert_apart(&self.specification.lines);
        assert_eq!(self.points.len(), self.measures.len());
        let places = self.points.iter();
        let places = places.map(|points| owner_places(drawn, points));
        let observations = OwnerObservations {
            drawn,
            measures: &self.measures,
            points: &self.points,
            places: places.collect(),
        };
        let lines = &self.specification.lines;
        let stack = board::StackObservations::of(observations, lines, self.process_alone());
        let mut panel = panels_panel(&self.specification, domain, &stack, coordinates)?;
        for line in &mut panel.lines {
            line.absent = stack.absent(line);
        }
        stack.owners().mark_combined(&mut panel, lines);
        for line in &mut panel.lines {
            line.owner = Some(crate::data::OwnerData::default());
        }
        if let (Some((total, source)), Some(line)) = (self.mac(), panel.lines.last_mut()) {
            line.owner = None;
            line.machine = Some((source, total.divisor));
        }
        self.own_put(&mut panel);
        Ok(panel)
    }

    /// Lets go of what the owners read, up to 25 MB over the charts of a day, once the chart is
    /// drawn over spans. Only a chart of seconds reads it again, for the table that lists the
    /// highest of each line.
    pub(super) fn points_let_go(&mut self) {
        self.points = Vec::new();
    }

    #[cfg(test)]
    pub fn holds_points_test(&self) -> bool {
        !self.points.is_empty()
    }

    /// Whether the chart draws one process alone, which has a start and an end.
    fn process_alone(&self) -> bool {
        self.specification.board.alone && matches!(&self.keys[..], [(KeyKind::Process, _)])
    }

    /// Puts what each line is known by in the panel.
    fn own_put(&self, panel: &mut Panel) {
        // A numbered name can pass to another App or executable as ranks change.
        for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
            if let Some((kind, key)) = reading.channel.and_then(|index| self.keys.get(index)) {
                let bytes = crate::live_request::app_key_bytes_hex(key);
                line.legend_id = Some(format!("{}:{kind:?}:{bytes}", reading.key));
            }
        }
    }
}

/// What opens the names of many programs of macOS itself. A list cuts a long name at its end, so
/// with this they all read alike.
const APPLE_PREFIX: &str = "com.apple.";

/// How many digits the hash has that `cargo` ends the name of a test or an example program with.
const BUILD_HASH_DIGITS: usize = 16;
/// How many of them a line keeps, which tells two builds of one program apart.
const BUILD_HASH_KEPT: usize = 4;
/// What the program named as its App is called beside it.
pub const MAIN_PROGRAM: &str = "Main program";

/// The name of the App of key `key` of kind `kind` on its line, a bundle's without its `.app`, one
/// of macOS without the prefix Apple gives its own, and one a build ended in a hash with only its
/// first digits.
#[must_use]
pub fn app_name(kind: KeyKind, key: &[u8]) -> String {
    let name = app_display_name(kind, key);
    let stem = name.strip_suffix(".app").unwrap_or(&name);
    let own = match stem.strip_prefix(APPLE_PREFIX) {
        Some(own) if !own.is_empty() => own,
        _ => stem,
    };
    let program = program_name(own.as_bytes()).len();
    if program == own.len() {
        return own.to_owned();
    }
    let kept = program + 1 + BUILD_HASH_KEPT;
    own[..kept].to_owned()
}

/// What to call the executable `program` beside the App `app`, whose name stands there already and
/// would leave a helper's own name no room.
#[must_use]
pub fn app_program_name(app: &str, program: String) -> String {
    if program == app {
        return MAIN_PROGRAM.into();
    }
    let own = program.strip_prefix(app);
    match own.and_then(|own| own.strip_prefix(' ')) {
        Some(own) if !own.is_empty() => own.to_owned(),
        _ => program,
    }
}

/// What `app` is known by from one build to the next. Every build of a test program ends its name
/// another way, and the reader takes them for one program.
#[must_use]
pub fn app_known((kind, key): (KeyKind, &[u8])) -> AppKeyed {
    let name = match kind {
        KeyKind::Executable => program_name(key),
        KeyKind::Bundle | KeyKind::Ungrouped | KeyKind::Process | KeyKind::Started => key,
    };
    (kind, name.to_vec())
}

/// `name`, an executable's, without the hash that `cargo` ends the name of a test or an example
/// program with.
fn program_name(name: &[u8]) -> &[u8] {
    let ending = BUILD_HASH_DIGITS + 1;
    let Some(program) = name.len().checked_sub(ending).filter(|end| *end > 0) else {
        return name;
    };
    let hash = |byte: &u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    if name[program] == b'-' && name[program + 1..].iter().all(hash) {
        &name[..program]
    } else {
        name
    }
}

/// The name of the App of key `key` of kind `kind` as its files name it, a bundle's with its
/// `.app`.
#[must_use]
pub fn app_display_name(kind: KeyKind, key: &[u8]) -> String {
    let key = match kind {
        KeyKind::Bundle => model::programs::AppKey::Bundle(key),
        KeyKind::Executable => model::programs::AppKey::Executable(key),
        KeyKind::Ungrouped | KeyKind::Process | KeyKind::Started => {
            unreachable!("only a key of one App names it")
        }
    };
    let mut name = String::with_capacity(key.name().len());
    model::byte_display::append(&mut name, key.name());
    name
}

/// The place in `points` of the point of each of `drawn` that stands for the same second or
/// span, none where the owners have none. Both run oldest first, and two readings of one wall
/// second share that second's point.
fn owner_places(drawn: &FilesPoints<'_>, points: &OwnerPoints) -> Vec<Option<usize>> {
    let mut places = Vec::with_capacity(drawn.count());
    let mut place = 0;
    for index in 0..drawn.count() {
        let second = drawn.wall_second(index);
        while place < points.count() && points.wall_second(place) < second {
            place += 1;
        }
        places
            .push((place < points.count() && points.wall_second(place) == second).then_some(place));
    }
    places
}

/// The points a chart by owner draws: at each of the page's points, the owners' point of its
/// second or span under each measure the chart draws.
struct OwnerObservations<'drawn> {
    drawn: &'drawn FilesPoints<'drawn>,
    measures: &'drawn [usize],
    /// The owners' points under each of `measures`.
    points: &'drawn [OwnerPoints],
    /// The place of each of `points` at each of the page's points, in the order of `points`.
    places: Vec<Vec<Option<usize>>>,
}

/// What gives the values of a line of a chart by owner.
#[derive(Clone, Copy)]
enum OwnerSource {
    /// The owners' points at this place among the measures the chart draws.
    Owners(usize, OwnerLine),
    /// A line of the page's own points, as the whole Mac's reading is.
    Page(Line),
}

/// Whose readings a line keyed by a measure's name draws.
fn owner_line(reading: &Reading) -> OwnerLine {
    match reading.channel {
        Some(place) => OwnerLine::Drawn(place),
        None if reading.stack == Some(false) => OwnerLine::Everyone,
        None => OwnerLine::Other,
    }
}

impl OwnerObservations<'_> {
    /// Whether the files hold a reading of the Apps at the page's point `index`.
    fn holds(&self, index: usize) -> bool {
        self.points
            .iter()
            .zip(&self.places)
            .all(|(points, places)| places[index].is_some_and(|place| points.reads(place)))
    }

    /// An owner point can combine ticks even at the finest level when the wall clock repeats.
    /// The whole Mac's line still reads the individual tick there.
    fn mark_combined(&self, panel: &mut Panel, readings: &[Reading]) {
        let owners = self.points.iter().zip(&self.places);
        for (index, (points, places)) in self.measures.iter().zip(owners) {
            let key = measure(*index).name;
            let mut combined = None;
            for (index, place) in places.iter().enumerate() {
                if place.is_some_and(|place| points.ticks(place) > 1) {
                    combined.get_or_insert_with(|| vec![false; places.len()])[index] = true;
                }
            }
            if let Some(combined) = combined {
                let combined: Arc<[bool]> = combined.into();
                for (line, reading) in panel.lines.iter_mut().zip(readings) {
                    if reading.key == key {
                        line.combined = Some(Arc::clone(&combined));
                    }
                }
            }
        }
    }
}

impl OwnerObservations<'_> {
    fn count(&self) -> usize {
        self.drawn.count()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        self.drawn.wall_ns(index)
    }

    fn source(&self, reading: &Reading) -> OwnerSource {
        let mut measures = self.measures.iter().map(|index| measure(*index).name);
        match measures.position(|measure| measure == reading.key) {
            Some(owners) => OwnerSource::Owners(owners, owner_line(reading)),
            None => OwnerSource::Page(self.drawn.source(reading)),
        }
    }

    fn value(&self, source: OwnerSource, index: usize) -> (Option<f32>, Evidence) {
        let (owners, line) = match source {
            OwnerSource::Page(line) => return self.drawn.value(line, index),
            OwnerSource::Owners(owners, line) => (owners, line),
        };
        let Some(place) = self.places[owners][index] else {
            return (None, Evidence::default());
        };

        // An owner's mean is finite and narrows as a line's value does.
        let points = &self.points[owners];
        let value = points.value(place, line).and_then(|value| value.to_f32());
        (value, points.evidence(place, line))
    }

    /// How many seconds the page's point `index` stands for in which the line of `source` could be
    /// read. An App that ran for some of them used nothing in the others.
    fn seconds_read(&self, source: OwnerSource, index: usize) -> u64 {
        match source {
            OwnerSource::Page(line) => self.drawn.seconds_read(line, index),
            OwnerSource::Owners(owners, _) => {
                self.places[owners][index].map_or(0, |place| self.points[owners].ticks(place))
            }
        }
    }
}
