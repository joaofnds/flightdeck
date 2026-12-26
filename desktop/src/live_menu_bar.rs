//! Keeps the menu bar's graph with the recording for as long as the app runs, whether its window is
//! open or closed. The app's timer calls `follow` at each tick, which reads the recording only
//! once the graph's next points have been written, since the layers move the graph in between.
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, Global};
use recording_files::read::ReadingName;

use super::preferences;
#[cfg(feature = "automation")]
use crate::data::Panel;
use crate::live_minutes::MinutesError;
use crate::live_plot::{Begin, Look, Motion, Plots, Shown, Studio, motion_reduced};
use crate::menu_bar::MenuBarItem;
use crate::menu_bar_graph::{GraphRead, GraphReader, PLOT, READ_EVERY_SECONDS};

/// How often the colors given to new Apps are saved. A save waits for the disk, and a Mac that
/// builds software starts new Apps all the time.
const COLORS_SAVED_SECONDS: u64 = 600;

/// The graph of the live recording that the menu bar's item shows.
pub(super) struct MenuBarGraph {
    plots: Plots,
    schedule: Schedule,
    /// None while a read has it.
    reader: Option<GraphReader>,
    /// Why the last read failed, so that each reason is reported once.
    failed: Option<MinutesError>,
    /// The newest second read when the colors were last saved.
    colors_saved: Option<u64>,
    #[cfg(feature = "automation")]
    panel: Option<Rc<Panel>>,
}

impl Global for MenuBarGraph {}

/// Has `studio` show the graph of `recording`.
pub(super) fn install(recording: PathBuf, studio: Studio, cx: &mut App) {
    let mut plots = Plots::new();
    plots.draw_with(studio);
    let colors = preferences::colors(cx);
    cx.set_global(MenuBarGraph {
        plots,
        schedule: Schedule::new(READ_EVERY_SECONDS),
        reader: Some(GraphReader::new(recording, colors)),
        failed: None,
        colors_saved: None,
        #[cfg(feature = "automation")]
        panel: None,
    });
}

/// The newest wall second the graph has read, none before its first.
pub(super) fn newest_second(cx: &App) -> Option<u64> {
    let newest = cx.try_global::<MenuBarGraph>()?.schedule.newest?;
    Some(newest.wall_second)
}

/// Reads the graph at `now` where the recorder, whose last tick written is `appended`, wrote what
/// its next points need.
pub(super) fn follow(now: SystemTime, appended: Option<u64>, cx: &mut App) {
    let Some(appended) = appended.filter(|_| cx.has_global::<MenuBarGraph>()) else {
        return;
    };
    let graph = cx.global_mut::<MenuBarGraph>();
    if !graph.schedule.due(appended) {
        return;
    }
    let Some(mut reader) = graph.reader.take() else {
        return;
    };

    graph.schedule.asks(appended);
    let end = since_epoch(now).as_secs() + 1;
    let clock = (Instant::now(), now);
    let reading = cx.background_executor().spawn(async move {
        let read = reader.read(end);
        (reader, read)
    });
    let shows = cx.spawn(async move |cx| {
        let (reader, read) = reading.await;
        cx.update(|cx| follow_shows((reader, read), clock, cx));
    });
    shows.detach();
}

/// Shows what the reader read once `clock` gave an instant and what the wall clock read then, and
/// saves the colors it gave where the last save is long ago.
fn follow_shows(
    (reader, read): (GraphReader, Result<Option<GraphRead>, MinutesError>),
    clock: (Instant, SystemTime),
    cx: &mut App,
) {
    let motion = if motion_reduced(cx) {
        Motion::Steps
    } else {
        Motion::Glides
    };
    let scale = cx
        .try_global::<MenuBarItem>()
        .map_or(1.0, MenuBarItem::scale);
    let graph = cx.global_mut::<MenuBarGraph>();
    graph.reader = Some(reader);
    let failed = read.as_ref().err().cloned();
    if let Some(failed) = failed.as_ref().filter(|_| failed != graph.failed) {
        eprintln!("menu bar graph: {failed:?}");
    }
    graph.failed = failed;
    let read = read.ok().flatten();
    graph.schedule.read(read.as_ref().map(|read| read.newest));
    let Some(read) = read else {
        return;
    };

    let newest = read.newest.wall_second;
    graph.show(read, clock, (motion, scale));
    if graph.saves_colors(newest) {
        preferences::remember_colors(cx);
    }
}

impl MenuBarGraph {
    /// Whether to save the colors now that second `newest` was read, which it then counts from.
    fn saves_colors(&mut self, newest: u64) -> bool {
        // The clock may have been set back.
        let since = self.colors_saved.map(|saved| newest.abs_diff(saved));
        let saves = since.is_none_or(|since| since >= COLORS_SAVED_SECONDS);
        if saves {
            self.colors_saved = Some(newest);
        }
        saves
    }

    fn show(
        &mut self,
        read: GraphRead,
        (asked, wall): (Instant, SystemTime),
        (motion, scale): (Motion, f32),
    ) {
        let shown = Shown {
            panel: Rc::new(read.panel),
            look: Look::Mini,
            size: PLOT,
        };
        let now = Instant::now();
        let begin = Begin {
            now,
            wall: since_epoch(wall + now.duration_since(asked)).as_secs_f64(),
            window: Some(read.window),
            read: read.seconds,
            stride_seconds: 1,
            read_every_seconds: READ_EVERY_SECONDS,
            motion,
            picked: None,
            widths: [(shown.look.key(&shown.panel.id), PLOT.width)].into(),
            layered: true,
            scale,
        };
        self.plots.show_alone(&begin, &shown);
        #[cfg(feature = "automation")]
        {
            self.panel = Some(shown.panel);
        }
    }
}

/// What the menu bar's graph shows: how it stands, as `plots` says of the page's, and its layers
/// from the lowest up. None before its first reading.
#[cfg(feature = "automation")]
pub(crate) fn menu_bar_report(cx: &App) -> Option<serde_json::Value> {
    let graph = cx.try_global::<MenuBarGraph>()?;
    let panel = graph.panel.as_ref()?;
    let mut report = graph.plots.report(Instant::now());
    let lines = panel.lines.iter();
    report["layers"] = lines
        .map(|line| {
            let newest = line.values.iter().rev().find_map(|value| *value);
            serde_json::json!({"name": line.name, "color": line.color, "newest": newest})
        })
        .collect();
    Some(report)
}

/// When a read of the graph finds its next points whole. It counts by the recorder's ticks, a
/// second apart, so it never reads while a second of a point is yet to be written.
pub(super) struct Schedule {
    every_seconds: u64,
    newest: Option<ReadingName>,
    /// The tick the recorder had written when the graph was last read.
    asked: Option<u64>,
}

impl Schedule {
    /// That of a graph read at each whole `every_seconds` of the clock, where a point ends.
    pub(super) fn new(every_seconds: u64) -> Self {
        assert!(every_seconds > 0);
        Self {
            every_seconds,
            newest: None,
            asked: None,
        }
    }

    /// Whether to read now that the recorder has written its tick `appended`.
    pub(super) fn due(&self, appended: u64) -> bool {
        if self.asked == Some(appended) {
            return false;
        }
        let Some(newest) = self.newest else {
            return true;
        };

        let end = newest.wall_second + 1;
        // Floors to when it was last to be read.
        let next = (end / self.every_seconds + 1) * self.every_seconds;
        let written = appended.checked_sub(newest.tick);
        // A recorder that started again counts from zero.
        written.is_none_or(|ticks| ticks >= next - end)
    }

    pub(super) fn asks(&mut self, appended: u64) {
        self.asked = Some(appended);
    }

    /// Takes the newest reading that the read found, none where it found none.
    pub(super) fn read(&mut self, newest: Option<ReadingName>) {
        self.newest = newest;
    }
}

/// How long after the epoch `now` is. A clock set before it reads as the epoch, where no recording
/// has a reading.
pub(super) fn since_epoch(now: SystemTime) -> Duration {
    now.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO)
}

#[cfg(test)]
#[path = "live_menu_bar_tests.rs"]
mod tests;
