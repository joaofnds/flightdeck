//! Keeps the menu bar with the recording for as long as the app runs, whether its window is open or
//! closed. The app's timer calls `follow` at each tick. All of it shows what the recorder told of
//! last, where it tells of it, and the graphs read the recording for the rest. They do so only once
//! their next points have been written, since the layers move them in between.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, Global};
use recording_files::read::ReadingName;

use super::preferences;
use crate::data::Panel;
use crate::live_minutes::MinutesError;
use crate::live_plot::{Begin, Look, Motion, Plots, Shown, Studio, motion_reduced};
use crate::menu_bar::{self, MenuBarItem, Studios};
use crate::menu_bar_choice::{Choice, Form, Names, Paint, Reading, ReadingChoice};
use crate::menu_bar_color_panel::ColorPanel;
use crate::menu_bar_graph::{self, GraphRead, GraphReader, Wanted};
use crate::menu_bar_paint::{AppShare, Ink};
use crate::menu_bar_recent::Recent;
use crate::menu_bar_showing::{Level, Showing};

/// How often the colors given to new Apps are saved. A save waits for the disk, and a Mac that
/// builds software starts new Apps all the time.
const COLORS_SAVED_SECONDS: u64 = 600;

/// What the user chose for the menu bar to show. An app without it shows what a new user sees.
#[derive(Default)]
struct Chosen(Choice);

impl Global for Chosen {}

/// What the menu bar's item shows of the live recording.
pub(super) struct MenuBar {
    recording: PathBuf,
    /// What each of the last seconds read says, by which the item shows it.
    showings: Vec<Showing>,
    beat: Beat,
    /// What each App has of the readings shown by App.
    apps: BTreeMap<Reading, Vec<AppShare>>,
    graphs: Vec<Graph>,
    /// What the menu bar wrote in when the graphs were last drawn.
    ink: Ink,
    /// The newest wall second told or read, none before the first.
    newest: Option<u64>,
    /// What the graphs and the bars by App need of the files, none where the user has neither.
    wanted: Option<Wanted>,
    schedule: Schedule,
    /// The last tick the recorder said it wrote, which stays once it stops.
    appended: Option<u64>,
    /// None before the first read, and while a read has it.
    reader: Option<GraphReader>,
    reads: bool,
    /// Why the last read failed, so that each reason is reported once.
    failed: Option<MinutesError>,
    /// The newest second read when the colors were last saved.
    colors_saved: Option<u64>,
}

impl Global for MenuBar {}

/// What the item last showed the Mac of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Beat {
    /// Nothing yet, or something else than the user wants now.
    Due,
    /// Seconds that nobody read.
    Unread,
    /// This stretch of `Refresh::seconds`.
    Of(u64),
}

struct Graph {
    reading: Reading,
    plots: Plots,
    #[cfg(any(test, feature = "automation"))]
    panel: Option<Rc<Panel>>,
}

/// Takes what the user chose in an earlier run.
pub(super) fn install_choice(cx: &mut App) {
    if let Some(kept) = preferences::menu_bar(cx) {
        cx.set_global(Chosen(Choice::of_kept(&kept)));
    }
}

/// What the user has the menu bar show.
pub(crate) fn choice(cx: &App) -> Choice {
    let chosen = cx.try_global::<Chosen>();
    chosen.map_or_else(Choice::default, |chosen| chosen.0.clone())
}

/// Has the menu bar show `choice` from now on, and in every later run.
pub(crate) fn choose(choice: Choice, cx: &mut App) {
    if cx.default_global::<Chosen>().0 == choice {
        return;
    }
    preferences::remember_menu_bar(&choice, cx);
    cx.set_global(Chosen(choice));
    let choice = &cx.global::<Chosen>().0;
    if let Some(item) = cx.try_global::<MenuBarItem>() {
        let studios = item.arrange(choice);
        arranged(studios, cx);
    }
    cx.refresh_windows();
}

/// What the reading `one` is of reads now, in words.
pub(crate) fn said(one: &ReadingChoice, cx: &App) -> String {
    let unread = Recent::default();
    let recent = super::collection::collector_recent(cx).map_or(&unread, Rc::as_ref);
    Showing::of(one, true, recent).says
}

/// Opens macOS's panel of colors, which gives `reading` each color the user picks there.
pub(crate) fn pick_color(reading: Reading, cx: &mut App) {
    let shown = match choice(cx).of(reading).paint {
        Paint::Fixed(color) => color,
        Paint::Apps | Paint::Level | Paint::Ink => Ink::Light.color(),
    };
    // macOS has one panel, which the last to hold it closes, so that one lets go of it first.
    pick_color_end(cx);
    let application = cx.to_async();
    let hidden = super::background::controlled(cx);
    let panel = ColorPanel::open(shown, hidden, move |color| {
        application.update(|cx| {
            let mut choice = choice(cx);
            choice.of_mut(reading).paint = Paint::Fixed(color);
            choose(choice, cx);
        });
    });
    match panel {
        Ok(panel) => cx.set_global(panel),
        Err(error) => eprintln!("{error}"),
    }
}

/// Closes the panel of colors, where it is open, once nothing shows what it changes.
pub(crate) fn pick_color_end(cx: &mut App) {
    if cx.has_global::<ColorPanel>() {
        cx.remove_global::<ColorPanel>();
    }
}

/// Has the menu bar show `recording`, each graph on one of `studios`.
pub(super) fn install(recording: PathBuf, studios: Studios, cx: &mut App) {
    cx.set_global(MenuBar {
        recording,
        showings: Vec::new(),
        beat: Beat::Due,
        apps: BTreeMap::new(),
        graphs: Vec::new(),
        ink: Ink::Light,
        newest: None,
        wanted: None,
        schedule: Schedule::new(1),
        appended: None,
        reader: None,
        reads: false,
        failed: None,
        colors_saved: None,
    });
    arranged(studios, cx);
}

/// Takes that the item was arranged for the choice there is now, whose graphs `studios` draw.
pub(super) fn arranged(studios: Studios, cx: &mut App) {
    if !cx.has_global::<MenuBar>() {
        return;
    }
    let choice = choice(cx);
    let wanted = Wanted::of(&choice);
    let bar = cx.global_mut::<MenuBar>();
    bar.apps.retain(|reading, _| {
        let mut shown = choice.shown();
        shown.any(|one| one.reading == *reading && one.paint == Paint::Apps)
    });
    bar.reader = bar
        .reader
        .take()
        .filter(|reader| Some(reader.wanted()) == wanted.as_ref());
    let mut last = std::mem::take(&mut bar.graphs);
    for (reading, studio) in studios {
        let stays = last.iter().position(|graph| graph.reading == reading);
        let graph = match (studio, stays) {
            (None, Some(stays)) => last.swap_remove(stays),
            (studio, _) => Graph::new(reading, studio),
        };
        bar.graphs.push(graph);
    }
    let every_seconds = wanted.as_ref().map_or(1, Wanted::every_seconds);
    bar.schedule = Schedule::new(every_seconds);
    bar.wanted = wanted;
    bar.beat = Beat::Due;
}

/// The newest wall second the menu bar has shown, none before the first.
pub(super) fn newest_second(cx: &App) -> Option<u64> {
    cx.try_global::<MenuBar>()?.newest
}

/// Shows the Mac at `now`, of which the recorder told `recent` last and wrote tick `appended`.
pub(super) fn follow(
    now: SystemTime,
    appended: Option<u64>,
    recent: Option<&Recent>,
    cx: &mut App,
) {
    if !cx.has_global::<MenuBar>() {
        return;
    }
    follow_ink(cx);
    follow_recent(recent, cx);
    let bar = cx.global_mut::<MenuBar>();
    bar.appended = appended.or(bar.appended);
    if let Some(appended) = bar.appended {
        follow_graphs(now, appended, recent, cx);
    }
}

/// Has the graphs drawn again where the menu bar turned light or dark since they were.
fn follow_ink(cx: &mut App) {
    let Some(ink) = cx.try_global::<MenuBarItem>().map(MenuBarItem::ink) else {
        return;
    };
    let bar = cx.global_mut::<MenuBar>();
    if bar.ink != ink {
        bar.ink = ink;
        bar.schedule.again();
    }
}

/// Shows what the last seconds read once the user wants the next of it.
fn follow_recent(recent: Option<&Recent>, cx: &mut App) {
    let choice = choice(cx);
    let bar = cx.global_mut::<MenuBar>();
    let second = recent.and_then(Recent::wall_second);
    bar.newest = second.or(bar.newest);
    // Floors to the stretch the second lies in.
    let beat = second.map_or(Beat::Unread, |second| {
        Beat::Of(second / choice.refresh.seconds())
    });
    if bar.beat == beat {
        return;
    }

    bar.beat = beat;
    let unread = Recent::default();
    let recent = recent.unwrap_or(&unread);
    let named = choice.names != Names::None;
    let shown = choice.shown();
    let showings: Vec<_> = shown.map(|one| Showing::of(one, named, recent)).collect();
    if turns_a_graph(&choice, &bar.showings, &showings) {
        bar.schedule.again();
    }
    bar.showings = showings;
    show(cx);
}

/// Whether a graph in the color of its reading's level has another from `last` to `next`.
fn turns_a_graph(choice: &Choice, last: &[Showing], next: &[Showing]) -> bool {
    next.iter().any(|next| {
        let one = choice.of(next.reading);
        let mut last = last.iter();
        let last = last.find(|last| last.reading == next.reading);
        one.paint == Paint::Level
            && one.shows(Form::Graph)
            && last.is_some_and(|last| last.level != next.level)
    })
}

/// Has the item show what there is to show.
fn show(cx: &App) {
    let bar = cx.global::<MenuBar>();
    if let Some(item) = cx.try_global::<MenuBarItem>() {
        let shown = menu_bar::Shown {
            showings: bar.showings.clone(),
            apps: bar.apps.clone(),
        };
        item.show(shown, !motion_reduced(cx));
    }
}

/// Reads the graphs at `now` where the recorder, whose last tick written is `appended`, wrote what
/// their next points need.
fn follow_graphs(now: SystemTime, appended: u64, recent: Option<&Recent>, cx: &mut App) {
    let bar = cx.global::<MenuBar>();
    let Some(wanted) = bar.wanted.clone() else {
        return;
    };
    if bar.reads || !bar.schedule.due(appended) {
        return;
    }
    let colors = preferences::colors(cx);
    let bar = cx.global_mut::<MenuBar>();
    let last = bar.reader.take();
    let mut reader =
        last.unwrap_or_else(|| GraphReader::new(bar.recording.clone(), colors, wanted));

    bar.reads = true;
    bar.schedule.asks(appended);
    let end = since_epoch(now).as_secs() + 1;
    let clock = (Instant::now(), now);
    let told = recent.map(|recent| recent.last(appended, reader.told_seconds()));
    let reading = cx.background_executor().spawn(async move {
        let read = reader.read(end, told.as_deref().unwrap_or_default());
        (reader, read)
    });
    let shows = cx.spawn(async move |cx| {
        let (reader, read) = reading.await;
        cx.update(|cx| follow_graphs_show((reader, read), clock, cx));
    });
    shows.detach();
}

/// Shows what the reader read once `clock` gave an instant and what the wall clock read then, and
/// saves the colors it gave where the last save is long ago.
fn follow_graphs_show(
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
    let choice = choice(cx);
    let bar = cx.global_mut::<MenuBar>();
    bar.reads = false;
    if bar.wanted.as_ref() != Some(reader.wanted()) {
        // The user chose something else while it read.
        return;
    }
    let wanted = reader.wanted().clone();
    bar.reader = Some(reader);
    let failed = read.as_ref().err().cloned();
    if let Some(failed) = failed.as_ref().filter(|_| failed != bar.failed) {
        eprintln!("menu bar graph: {failed:?}");
    }
    bar.failed = failed;
    let read = read.ok().flatten();
    bar.schedule.read(read.as_ref().map(|read| read.newest));
    let Some(read) = read else {
        return;
    };

    let newest = read.newest.wall_second;
    // The recorder may have told of later seconds while the read went on.
    bar.newest = bar.newest.max(Some(newest));
    let apps = read.app_shares(&choice);
    let shares = apps != bar.apps;
    bar.apps = apps;
    bar.show_graphs(read, (&choice, &wanted), clock, (motion, scale));
    if bar.saves_colors(newest) {
        preferences::remember_colors(cx);
    }
    if shares {
        show(cx);
    }
}

impl MenuBar {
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

    fn show_graphs(
        &mut self,
        read: GraphRead,
        (choice, wanted): (&Choice, &Wanted),
        (asked, wall): (Instant, SystemTime),
        (motion, scale): (Motion, f32),
    ) {
        let now = Instant::now();
        let begin = Begin {
            now,
            wall: since_epoch(wall + now.duration_since(asked)).as_secs_f64(),
            window: Some(read.window),
            read: read.seconds,
            stride_seconds: 1,
            read_every_seconds: wanted.every_seconds(),
            motion,
            picked: None,
            widths: BTreeMap::new(),
            layered: true,
            scale,
        };
        for (reading, panel) in read.panels {
            let mut graphs = self.graphs.iter_mut();
            let graph = graphs.find(|graph| graph.reading == reading);
            let (Some(graph), Some(mut panel)) = (graph, panel) else {
                continue;
            };
            let mut showings = self.showings.iter();
            let showing = showings.find(|showing| showing.reading == reading);
            let level = showing.map_or(Level::Usual, |showing| showing.level);
            let look = (choice.of(reading), choice.graph_style);
            menu_bar_graph::paint(&mut panel, look, (self.ink, level));
            graph.show(panel, wanted, &begin);
        }
    }
}

impl Graph {
    fn new(reading: Reading, studio: Option<Studio>) -> Self {
        let mut plots = Plots::new();
        if let Some(studio) = studio {
            plots.draw_with(studio);
        }
        Self {
            reading,
            plots,
            #[cfg(any(test, feature = "automation"))]
            panel: None,
        }
    }

    fn show(&mut self, panel: Panel, wanted: &Wanted, begin: &Begin) {
        let shown = Shown {
            panel: Rc::new(panel),
            look: Look::Mini,
            size: wanted.plot(),
        };
        let widths = [(shown.look.key(&shown.panel.id), shown.size.width)].into();
        let begin = Begin {
            widths,
            read: begin.read.clone(),
            ..*begin
        };
        self.plots.show_alone(&begin, &shown);
        #[cfg(any(test, feature = "automation"))]
        {
            self.panel = Some(shown.panel);
        }
    }
}

/// What the menu bar's item shows: what it says of each reading, what each App has of those by App,
/// and each graph as it stands, as `plots` says of the page's, with its layers from the lowest up.
#[cfg(feature = "automation")]
pub(crate) fn menu_bar_report(cx: &App) -> Option<serde_json::Value> {
    let bar = cx.try_global::<MenuBar>()?;
    let graphs = bar.graphs.iter().filter_map(|graph| {
        let panel = graph.panel.as_ref()?;
        let mut report = graph.plots.report(Instant::now());
        let lines = panel.lines.iter();
        report["reading"] = serde_json::json!(graph.reading);
        report["layers"] = lines
            .map(|line| {
                let newest = line.values.iter().rev().find_map(|value| *value);
                serde_json::json!({"name": line.name, "color": line.color, "newest": newest})
            })
            .collect();
        Some(report)
    });
    let apps = bar.apps.iter().map(|(reading, apps)| {
        let apps = apps.iter().map(
            |app| serde_json::json!({"color": format!("#{:06x}", app.color), "share": app.share}),
        );
        serde_json::json!({"reading": reading, "apps": apps.collect::<Vec<_>>()})
    });
    Some(serde_json::json!({
        "readings": bar.showings,
        "by_app": apps.collect::<Vec<_>>(),
        "graphs": graphs.collect::<Vec<_>>(),
    }))
}

/// Whether the graphs were drawn since the menu bar last turned light or dark, which the app sees
/// at its next look at the recorder.
#[cfg(feature = "automation")]
pub(crate) fn menu_bar_graphs_inked(cx: &App) -> bool {
    let ink = cx.try_global::<MenuBarItem>().map(MenuBarItem::ink);
    let (Some(bar), Some(ink)) = (cx.try_global::<MenuBar>(), ink) else {
        return true;
    };
    bar.graphs.is_empty() || bar.ink == ink && bar.schedule.newest.is_some()
}

/// When a read of the graphs finds their next points whole. It counts by the recorder's ticks, a
/// second apart, so it never reads while a second of a point is yet to be written.
pub(super) struct Schedule {
    every_seconds: u64,
    newest: Option<ReadingName>,
    /// The tick the recorder had written when the graphs were last read.
    asked: Option<u64>,
}

impl Schedule {
    /// That of graphs read at each whole `every_seconds` of the clock, where a point ends.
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

    /// Has the graphs read again at once, since they are to look otherwise.
    fn again(&mut self) {
        self.asked = None;
        self.newest = None;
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
