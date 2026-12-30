//! What the page says the Mac does now, read between two seconds of the recorder where the user
//! asked for more than one update a second. The files hold no such reading, so the charts and
//! everything the user can go back to stay the recorder's.
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime};

use collector::between::Between as Reading;
use gpui::Context;
use recording_files::read::Points;
use serde_json::Value;

use super::{FilesChart, LiveDashboard, Page};
use crate::data::{Line, Panel};
use crate::live_graphs::Graphs;
use crate::live_updates::Updates;

/// The least and the most a reading may stand apart from the one it counts from, a second before,
/// for its rates to say what the Mac does now. Under it a counter that moves in steps reads as a
/// burst, as the first reading of a page can. Past it, as after a hover, the rates describe
/// a time the user did not ask about.
const APART_MIN: Duration = Duration::from_millis(200);
const APART_MAX: Duration = Duration::from_millis(1_500);
/// How long after the recorder reads the Mac the page shows what it read, so the readings between
/// two of those come as far from each as from one another.
const SHOWN_AFTER: Duration = Duration::from_millis(80);

#[derive(Default)]
pub(super) struct Between {
    sampler: Option<Sampler>,
    said: Option<Said>,
    /// Reads the Mac at each turn until the page lets go of it.
    turns: Option<gpui::Task<()>>,
    #[cfg(feature = "automation")]
    said_count: u64,
}

/// What a reading said of the Mac, for the graphs `graphs`.
pub(super) struct Said {
    graphs: Arc<Graphs>,
    wall_ns: u64,
    panels: Vec<Panel>,
    summary: Value,
}

/// The thread that reads the Mac, which ends once nobody can ask it. The handles of its sources
/// stay on the thread that opened them.
struct Sampler {
    asks: mpsc::Sender<Ask>,
}

/// Asks for the newest second of `points` as the Mac is now, none where the reading says nothing.
struct Ask {
    turn: usize,
    points: Arc<Points>,
    answer: mpsc::Sender<Option<(Points, u64)>>,
}

impl Sampler {
    /// Begins to read the Mac at `turns` moments of each second.
    fn begin(turns: usize) -> std::io::Result<Self> {
        let (asks, asked) = mpsc::channel();
        std::thread::Builder::new()
            .name("between seconds".into())
            .spawn(move || sample(turns, &asked))?;
        Ok(Self { asks })
    }
}

fn sample(turns: usize, asked: &mpsc::Receiver<Ask>) {
    let mut reading = match Reading::open(turns) {
        Ok(reading) => reading,
        Err(error) => {
            eprintln!("flightdeck: the Mac could not be read between seconds: {error}");
            return;
        }
    };
    for Ask {
        turn,
        points,
        answer,
    } in asked
    {
        let said = sample_points(&mut reading, turn, &points);
        // The page can let go of what it asked before the answer is there.
        if answer.send(said).is_err() {}
    }
}

/// The newest second of `points` as the Mac is now, and when it was read. An App that rested in the
/// second goes on resting until the recorder reads it at work.
fn sample_points(reading: &mut Reading, turn: usize, points: &Points) -> Option<(Points, u64)> {
    let newest = match points.newest() {
        Ok(newest) => newest?,
        Err(error) => {
            eprintln!("flightdeck: the second to go on from was refused: {error:?}");
            return None;
        }
    };
    let read = match reading.read(turn, |program| newest.worked(program)) {
        Ok(read) => read,
        Err(error) => {
            eprintln!("flightdeck: reading the Mac between seconds failed: {error}");
            return None;
        }
    };
    let tick = read.second().tick;
    let apart = Duration::from_nanos(tick.elapsed_ns?);
    if !(APART_MIN..=APART_MAX).contains(&apart) {
        return None;
    }
    match newest.between(read.second(), read) {
        Ok(points) => Some((points, tick.wall_ns)),
        Err(error) => {
            eprintln!("flightdeck: the reading between seconds was refused: {error:?}");
            None
        }
    }
}

/// What the next reading is to answer for: a page that holds the newest second alone.
struct Turn {
    /// Which of the turns of a second it is.
    place: usize,
    page: Box<Page>,
    points: Arc<Points>,
    asks: mpsc::Sender<Ask>,
}

impl Turn {
    /// Waits for the reading and draws what the page says of it.
    fn take(self) -> Option<Said> {
        let (answer, answered) = mpsc::channel();
        let ask = Ask {
            turn: self.place,
            points: self.points,
            answer,
        };
        // Where the thread ended it said why, and the page goes on with the recorder's seconds.
        self.asks.send(ask).ok()?;
        let (points, wall_ns) = answered.recv().ok()??;

        let mut chart = FilesChart::with_page(*self.page);
        chart.newest_wall_ns = Some(wall_ns);
        chart.seconds = points;
        let panels = match chart.read_board_newest() {
            Ok(panels) => panels?,
            Err(error) => {
                eprintln!("flightdeck: the reading between seconds drew nothing: {error}");
                return None;
            }
        };
        Some(Said {
            graphs: Arc::clone(&chart.graphs),
            wall_ns,
            panels: Arc::unwrap_or_clone(panels),
            summary: chart.readouts(),
        })
    }
}

impl LiveDashboard {
    /// At the window's tick, begins to read the Mac between seconds where the page follows it and
    /// the user asked for that, and stops where nobody sees it.
    pub(super) fn files_between_tick(&mut self, cx: &mut Context<Self>) {
        let wanted = self.updates != Updates::Once
            && self.files_chart_draws()
            && !self.settings.open
            && self.live_followed();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        if !wanted {
            chart.between = Between::default();
            return;
        }
        if chart.between.turns.is_none() {
            // The recorder's own reading is one of the updates.
            let between = self.updates.per_second().strict_sub(1);
            chart.between.sampler = match Sampler::begin(collector::usize_from_u32(between)) {
                Ok(sampler) => Some(sampler),
                Err(error) => {
                    eprintln!("flightdeck: no thread to read the Mac between seconds: {error}");
                    None
                }
            };
            chart.between.turns = Some(turns(cx));
        }
    }

    /// Whether the numbers the page shows are those of the present Mac.
    fn files_between_shows(&self) -> bool {
        self.updates != Updates::Once
            && !self.settings.open
            && self.following_live_charts()
            && !self.board_second_named()
    }

    /// Lets go of the readings between seconds, which begin again at the window's next tick where
    /// the user still asks for them.
    pub(crate) fn files_between_let_go(&mut self) {
        if let Some(chart) = &mut self.files_chart {
            chart.between = Between::default();
        }
    }

    /// The next turn to read the Mac at and how long until then, none where the page reads the
    /// recorder's seconds alone.
    fn files_between_next(&self) -> Option<(usize, Duration)> {
        let chart = self.files_chart.as_ref()?;
        let now = (chart.window.clock)().duration_since(SystemTime::UNIX_EPOCH);
        let shown = Duration::from_nanos(chart.newest_wall_ns.unwrap_or_default()) + SHOWN_AFTER;
        next_turn(self.updates, now.unwrap_or_default().saturating_sub(shown))
    }

    fn files_between_turn(&self, turn: usize) -> Option<Turn> {
        if !self.files_between_shows() {
            return None;
        }
        let chart = self.files_chart_shown()?;
        if chart.read_second.is_some() || !chart.read_since_hidden {
            return None;
        }
        let points = if chart.points_hold(None) {
            Arc::clone(&chart.points)
        } else {
            Arc::new(chart.seconds.clone())
        };
        let mut page = chart.following();
        page.graphs = Arc::clone(&chart.graphs);
        page.read_shown.clone_from(&chart.read_shown);
        Some(Turn {
            place: turn,
            page: Box::new(page),
            points,
            asks: chart.between.sampler.as_ref()?.asks.clone(),
        })
    }

    fn files_between_take(&mut self, said: Option<Said>, cx: &mut Context<Self>) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        if said.is_none() && chart.between.said.is_none() {
            return;
        }
        #[cfg(feature = "automation")]
        {
            chart.between.said_count += u64::from(said.is_some());
        }
        chart.between.said = said;
        cx.notify();
    }

    /// What the last reading between seconds said, none where the page shows another second, and
    /// where the recorder has since read a newer one.
    fn files_between(&self) -> Option<&Said> {
        let chart = self.files_chart_shown()?;
        let said = chart.between.said.as_ref()?;
        let newest = chart.newest_wall_ns.unwrap_or_default();
        let serves = self.files_between_shows()
            && chart.read_second.is_none()
            && Arc::ptr_eq(&said.graphs, &chart.graphs)
            && said.wall_ns > newest;
        serves.then_some(said)
    }

    /// Line `name` of the graph `id` as it was read between seconds.
    pub(super) fn files_between_line(&self, id: &str, name: &str) -> Option<&Line> {
        let mut panels = self.files_between()?.panels.iter();
        let panel = panels.find(|panel| panel.id == id)?;
        panel.lines.iter().find(|line| line.name == name)
    }

    pub(super) fn files_between_summary(&self) -> Option<&Value> {
        Some(&self.files_between()?.summary)
    }

    /// How many readings the page showed between seconds and when it took the current one.
    /// The recorder's own reading has no such time.
    #[cfg(feature = "automation")]
    pub(crate) fn files_between_report(&self) -> Value {
        let count = self.files_chart.as_ref();
        let count = count.map(|chart| chart.between.said_count);
        serde_json::json!({
            "per_second": self.updates.per_second(),
            "between_seconds": count,
            "read_wall_ns": self.files_between().map(|said| said.wall_ns),
        })
    }
}

/// Has the page ask for a reading at each turn for as long as it keeps the task.
fn turns(cx: &Context<LiveDashboard>) -> gpui::Task<()> {
    cx.spawn(async move |view, cx| {
        let executor = cx.background_executor().clone();
        while let Some(page) = view.upgrade() {
            let Some((turn, due)) = page.read_with(cx, |page, _| page.files_between_next()) else {
                return;
            };
            drop(page);
            executor.timer(due).await;

            let Some(page) = view.upgrade() else {
                return;
            };
            let turn = page.read_with(cx, |page, _| page.files_between_turn(turn));
            drop(page);
            let said = match turn {
                Some(turn) => executor.spawn(async move { turn.take() }).await,
                None => None,
            };
            if let Some(page) = view.upgrade() {
                page.update(cx, |page, cx| page.files_between_take(said, cx));
            }
        }
    })
}

/// The next of the turns that stand between two of the recorder's readings, `shown` after the page
/// showed the last one, and how long until then. The turns divide each second evenly with the
/// recorder's own reading, which the page shows as it comes. None where there are none between.
fn next_turn(updates: Updates, shown: Duration) -> Option<(usize, Duration)> {
    let per_second = updates.per_second();
    if per_second == 1 {
        return None;
    }
    let period = updates.period();
    let into = Duration::from_nanos(u64::from(shown.subsec_nanos()));
    // One due within half a period is the one just read, whose timer ran a little early.
    let turns = (1..=2 * per_second).filter(|turn| turn % per_second != 0);
    let mut due = turns.map(|turn| (turn % per_second, (period * turn).saturating_sub(into)));
    let (turn, due) = due.find(|(_, due)| *due > period / 2)?;
    Some((usize::try_from(turn.strict_sub(1)).ok()?, due))
}

#[cfg(test)]
#[path = "live_files_between_turn_tests.rs"]
mod turn_tests;
