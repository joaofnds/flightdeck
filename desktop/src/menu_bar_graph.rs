//! The graphs the menu bar shows of the last minutes, and what each App has of the bars it shows by
//! App. This file reads them. It draws nothing.
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use gpui::{Pixels, Size, px, size};
use num_traits::ToPrimitive;
use recording_files::read::ReadingName;

use crate::chart_axes::TimeWindow;
use crate::charts;
use crate::charts::board::Limit;
use crate::data::{Line, Panel};
use crate::live_graphs::{self, Dashboard, Graphs};
use crate::live_minutes::{self, Asked, MinutesError, MinutesReader};
use crate::live_projection::StackRoom;
use crate::live_projection::files_projection::AppColors;
use crate::menu_bar_choice::{Choice, Form, GraphStyle, GraphTime, Paint, Reading, ReadingChoice};
use crate::menu_bar_layout::HEIGHT;
use crate::menu_bar_paint::{AppShare, Ink, app_shares};
use crate::menu_bar_popover::add_lines_up;
use crate::menu_bar_recent::{HELD_SECONDS, WholeSecond};
use crate::menu_bar_showing::Level;

/// The processor's graph by App, as the window has it.
pub(crate) const PROCESSOR_BY_APP: &str = "board-cpu";
/// The network's graph of one color, which draws what came in and what went out as their sum.
const NETWORK_ALONE: &str = "menu-bar-network";
/// The least time between two draws of graphs that the recorder tells all of.
const TOLD_EVERY_SECONDS_MIN: u64 = 5;
/// The least time between two reads of the files, which cost a closed app most of what it may take.
const READ_EVERY_SECONDS_MIN: u64 = 10;
/// How many times that long passes between two reads of the graphs that cost the most.
const TIMES_MAX: u64 = 3;
/// How far back a bar by App shares out what the Apps did.
const SHARED_SECONDS: u64 = 10;
/// How much of its color the area under a line of one color takes, and the area under a line
/// alone.
const FILL_AREA: f32 = 0.85;
const FILL_LINE: f32 = 0.0;
/// Room for no layer under a quarter of a point. A Mac at rest runs some eighty Apps, of which all
/// but a few take less, and a layer costs as much however thin it is.
const ROOM: StackRoom = StackRoom {
    layer_share_min: 0.25 / HEIGHT,
    ends_at_all: true,
    keyed: false,
};
/// All of what is read in percent.
const EVERY_PERCENT: Limit = Limit::of(100.0, 50.0);

/// The graphs of one color, which the window has no need of.
static PLAIN: LazyLock<Graphs> = LazyLock::new(|| {
    let plain = Dashboard::described(include_str!("menu_bar_graphs.json"));
    let plain = plain.unwrap_or_else(|error| unreachable!("a graph is described wrong: {error}"));
    plain.graphs.as_ref().clone()
});

/// What a choice needs read of the recording. Two choices with the same need no other reader.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wanted {
    /// The graph each reading is read from.
    graphs: Vec<(Reading, &'static str)>,
    /// Whether the recorder tells all that they draw.
    told: bool,
    time: GraphTime,
    width: f32,
}

/// What reads the graphs, one read at a time.
pub(crate) struct GraphReader {
    minutes: MinutesReader,
    wanted: Wanted,
}

/// The graphs as one read found them.
pub(crate) struct GraphRead {
    /// None where the recording says too little to draw one.
    pub panels: Vec<(Reading, Option<Panel>)>,
    pub newest: ReadingName,
    /// The time they show, which ends with the newest second read.
    pub window: TimeWindow,
    /// The wall seconds their plots draw from.
    pub seconds: Range<u64>,
}

impl Wanted {
    /// What `choice` needs, none where its bars, rings and numbers are all it shows.
    pub(crate) fn of(choice: &Choice) -> Option<Self> {
        let draws = |one: &&ReadingChoice| {
            let by_app = one.paint == Paint::Apps;
            one.shows(Form::Graph) || by_app && (one.shows(Form::Bar) || one.shows(Form::Ring))
        };
        let graphs = choice.shown().filter(draws);
        let graphs: Vec<_> = graphs.map(|one| (one.reading, graph_of(one))).collect();
        (!graphs.is_empty()).then(|| Self {
            told: live_minutes::tells(&described(&graphs)),
            graphs,
            time: choice.graph_time,
            width: choice.graph_width.points(),
        })
    }

    /// How large the plot of each graph is.
    pub(crate) fn plot(&self) -> Size<Pixels> {
        size(px(self.width), px(HEIGHT.to_f32().unwrap_or_default()))
    }

    /// The seconds a point of a graph stands for.
    fn point_seconds(&self) -> u64 {
        charts::plot_span_seconds(self.time.seconds(), self.plot().width, 1)
    }

    /// How often they are drawn, at whole times of the clock. Where the files alone hold one of
    /// them, all of them come from there. Each by App then costs as much to read as all the others
    /// together, so the more of those there are, the less often they are read. A point that a draw
    /// found short would change in view once the next has all of it, so it is as many seconds as
    /// some points stand for.
    pub(crate) fn every_seconds(&self) -> u64 {
        if self.told {
            return TOLD_EVERY_SECONDS_MIN.next_multiple_of(self.point_seconds());
        }
        let shipped = &live_graphs::shipped().graphs;
        let by_app = self
            .graphs
            .iter()
            .filter(|(_, id)| shipped.graph(id).is_some());
        let times = match by_app.count() {
            0 | 1 => 1,
            2 => 2,
            _ => TIMES_MAX,
        };
        (READ_EVERY_SECONDS_MIN * times).next_multiple_of(self.point_seconds())
    }
}

/// The graph that draws what `choice` is of. One by App is the window's own, so that an App has one
/// color and one place in both.
fn graph_of(choice: &ReadingChoice) -> &'static str {
    let by_app = choice.paint == Paint::Apps;
    let split = choice.figure.lines() == 2;
    match choice.reading {
        Reading::Processor if by_app => PROCESSOR_BY_APP,
        Reading::Processor => "menu-bar-processor",
        Reading::Memory if by_app => "board-memory",
        Reading::Memory => "menu-bar-memory",
        Reading::Graphics => "menu-bar-graphics",
        Reading::Temperature => "menu-bar-temperature",
        Reading::Fans => "menu-bar-fans",
        Reading::Power if by_app => "board-power",
        Reading::Power => "menu-bar-power",
        Reading::Disk if by_app => "board-disk",
        Reading::Disk if split => "menu-bar-disk-ways",
        Reading::Disk => "menu-bar-disk",
        Reading::Network if by_app => "board-network",
        Reading::Network if split => "menu-bar-network-ways",
        Reading::Network => NETWORK_ALONE,
        Reading::Battery => "menu-bar-battery",
    }
}

/// The graphs that `graphs` name.
fn described(graphs: &[(Reading, &'static str)]) -> Graphs {
    let shipped = &live_graphs::shipped().graphs;
    let mut described = Graphs::default();
    for (_, id) in graphs {
        let mut graph = shipped.only(id);
        if graph.is_empty() {
            graph = PLAIN.only(id);
        }
        assert_eq!(graph.len(), 1);
        described = described.with(&graph);
    }
    described
}

impl GraphReader {
    pub(crate) fn new(recording: PathBuf, colors: AppColors, wanted: Wanted) -> Self {
        let asked = Asked {
            graphs: described(&wanted.graphs),
            span_seconds: wanted.time.seconds(),
            point_seconds: wanted.point_seconds(),
            room: ROOM,
            every_seconds: wanted.every_seconds(),
        };
        let minutes = MinutesReader::new(recording, colors, asked);
        assert!(minutes.reach_seconds() <= HELD_SECONDS);
        Self { minutes, wanted }
    }

    /// How many of the last seconds told a draw takes, none where the recorder does not tell all of
    /// the graphs.
    pub(crate) fn told_seconds(&self) -> usize {
        if !self.wanted.told {
            return 0;
        }
        let Ok(seconds) = usize::try_from(self.minutes.reach_seconds()) else {
            unreachable!("a reach is at most HELD_SECONDS");
        };
        seconds
    }

    pub(crate) fn wanted(&self) -> &Wanted {
        &self.wanted
    }

    /// Reads the graphs on by `told`, the last `told_seconds`, where that is enough, and else from
    /// the files up to wall second `end`. None where there is no reading for them.
    pub(crate) fn read(
        &mut self,
        end: u64,
        told: &[WholeSecond],
    ) -> Result<Option<GraphRead>, MinutesError> {
        let read = match self.minutes.read_told(told)? {
            Some(read) => Some(read),
            None => self.minutes.read(end)?,
        };
        let Some(read) = read else {
            return Ok(None);
        };
        assert_eq!(read.panels.len(), self.wanted.graphs.len());
        let panels = self.wanted.graphs.iter().zip(read.panels);
        let panels = panels.map(|((reading, id), mut panel)| {
            assert_eq!(panel.id, *id);
            let fits = fit(*reading, &mut panel);
            (*reading, fits.then_some(panel))
        });
        Ok(Some(GraphRead {
            panels: panels.collect(),
            newest: read.newest,
            window: read.window,
            seconds: read.seconds,
        }))
    }
}

impl GraphRead {
    /// What each App had of the readings that `choice` has by App, in the last seconds read.
    pub(crate) fn app_shares(&self, choice: &Choice) -> BTreeMap<Reading, Vec<AppShare>> {
        let panels = self.panels.iter();
        let by_app = panels.filter(|(reading, _)| choice.of(*reading).paint == Paint::Apps);
        let shares = by_app.filter_map(|(reading, panel)| {
            Some((*reading, app_shares(panel.as_ref()?, SHARED_SECONDS)))
        });
        shares.collect()
    }
}

/// Has `panel`, the graph of `reading`, draw where there is no room for a scale. One that has an
/// end ends there, since it says nowhere where it ends and a little work would otherwise look like
/// all of it. False where no reading says where that is.
fn fit(reading: Reading, panel: &mut Panel) -> bool {
    match reading {
        Reading::Processor if panel.id == PROCESSOR_BY_APP => {
            if !end_at_cores(panel) {
                return false;
            }
        }
        Reading::Processor | Reading::Graphics | Reading::Battery => {
            each_part(panel, |part| part.board.limits = vec![EVERY_PERCENT]);
        }
        Reading::Network if panel.id == NETWORK_ALONE => add_lines_up(panel),
        _ => {}
    }
    each_part(panel, lower_whole);
    true
}

/// Has `panel`, the processor's graph by App, draw where it is tall enough to tell a Mac at rest
/// from one nobody read. False where no reading counts the Mac's cores.
pub(crate) fn fit_cores(panel: &mut Panel) -> bool {
    let ends = end_at_cores(panel);
    each_part(panel, |part| part.lines.retain(|line| !is_whole(line)));
    ends
}

/// Has `panel`, the processor's graph by App, end at all the Mac's cores. False where no reading
/// counts them.
fn end_at_cores(panel: &mut Panel) -> bool {
    let Some(every_core) = panel.board.all else {
        return false;
    };
    each_part(panel, |part| part.board.limits = vec![every_core]);
    true
}

/// Whether `line` is the one over a stack, of the whole Mac.
fn is_whole(line: &Line) -> bool {
    line.stack == Some(false)
}

/// Has the line over a stack lie at its foot in each second that was read. At its own height it
/// would cover the layers of a Mac at rest, and without it that Mac would look like one nobody
/// read.
fn lower_whole(panel: &mut Panel) {
    let read = |index: usize| panel.lines.iter().any(|line| line.values[index].is_some());
    let Some(place) = panel.lines.iter().position(is_whole) else {
        return;
    };
    let count = panel.lines[place].values.len();
    let foot = (0..count).map(|index| read(index).then_some(0.0)).collect();

    let whole = &mut panel.lines[place];
    whole.values = foot;
    whole.extremes = None;
}

/// Has `change` change what `panel` shows, and the same of the seconds past its window.
fn each_part(panel: &mut Panel, change: impl Fn(&mut Panel)) {
    if let Some(reached) = panel.reach.as_mut().map(Arc::make_mut) {
        change(reached);
    }
    change(panel);
}

/// Has `panel`, the graph of the reading `choice` is of, look as the user chose. One by App has the
/// colors of its Apps over a foot in the menu bar's `ink`, and any other one of its own, which the
/// ink and the `level` of the reading may give it.
pub(crate) fn paint(
    panel: &mut Panel,
    (choice, style): (&ReadingChoice, GraphStyle),
    (ink, level): (Ink, Level),
) {
    let Some(color) = ink.paint(choice.paint, level) else {
        each_part(panel, |part| {
            for whole in part.lines.iter_mut().filter(|line| is_whole(line)) {
                whole.color = format!("#{:06x}", ink.color());
            }
        });
        return;
    };
    let fill = match style {
        GraphStyle::Area => FILL_AREA,
        GraphStyle::Line => FILL_LINE,
    };
    each_part(panel, |part| {
        part.fill = Some(fill);
        for line in &mut part.lines {
            line.color = format!("#{color:06x}");
            line.fill = None;
        }
    });
}

#[cfg(test)]
#[path = "menu_bar_graph_tests.rs"]
mod tests;
