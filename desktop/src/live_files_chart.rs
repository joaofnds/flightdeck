//! The charts of Overview, CPU, Memory and GPU a test build given `--files` draws from the
//! recording's files.
use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{Context, Window};
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::directory::Directory;
use recording_files::lines::Line;
use recording_files::read::{Points, Reader};
use recording_files::retention::RetentionPeriod;
use serde_json::Value;

use super::{LiveDashboard, zoom_panel};
use crate::chart_axes::TimeWindow;
use crate::data::Panel;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::CPUHistory;
use crate::live_projection::{
    FILES_ROUTES, OVERVIEW_PLOT_PIXELS, Shown, newest_end, page_lines, page_panels, readout_lines,
    readout_summary, readout_summary_of,
};
use crate::live_source::Presentation;
use crate::time_range::{Anchor, LOADED_SECONDS, Range};
use cores::FilesCores;
use timings::{FilesTiming, FilesTimings};
use watch::{FilesWatch, Signal};

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

#[path = "live_files_cores.rs"]
mod cores;
#[cfg(test)]
#[path = "live_files_chart_tests.rs"]
mod tests;
#[path = "live_files_timings.rs"]
mod timings;
#[path = "live_files_watch.rs"]
mod watch;

impl LiveDashboard {
    /// Draws the charts of the pages the files draw from the files of `recording` while the
    /// page follows the newest second.
    pub(crate) fn draw_charts_from_files(&mut self, recording: PathBuf) {
        self.files_chart = Some(FilesChart::new(recording));
    }

    /// Gives the page what wakes it when the files change, so the charts draw a second as it
    /// lands rather than at the page's next tick.
    pub(crate) fn files_chart_wake_with(&mut self, signal: Signal) {
        if let Some(chart) = &mut self.files_chart {
            chart.wake_with(signal);
        }
    }

    /// At the window's tick, lets go of the watch on the files where the page draws no charts
    /// from them, and reads them where no watch follows them, since a watch's wake reads them
    /// as they change. A page the charts were not drawn for, or charts or a plot width the last
    /// frame drew that they were not read for, reads them at once, since the files may not
    /// change for a while.
    pub(crate) fn files_chart_tick(&mut self, cx: &mut Context<Self>) {
        let route = self.files_chart_route();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        let Some(route) = route else {
            chart.watch_let_go();
            return;
        };
        if chart.watch_follows() && chart.route == route && chart.read_for_frame() {
            return;
        }

        self.files_chart_read(cx);
    }

    /// At the wake of the watch on the files, reads them where the page draws its charts from
    /// them. A wake that arrives once the page draws none reads nothing, and the page's next
    /// tick lets go of the watch.
    pub(crate) fn files_chart_wake(&mut self, cx: &mut Context<Self>) {
        if self.files_chart_route().is_some() {
            self.files_chart_read(cx);
        }
    }

    /// Watches the files where the app gave the page a wake, reads them whether or not the
    /// watch failed, and draws the charts again where they hold a new second. Keeps why the
    /// charts may not be current, and lets go of it once the read and the watch succeed.
    pub(crate) fn files_chart_read(&mut self, cx: &mut Context<Self>) {
        let route = self.files_chart_route();
        let range = self.range;
        let (Some(chart), Some(route)) = (&mut self.files_chart, route) else {
            return;
        };

        let watched = chart.watch_keep();
        let read = chart.read(route, range, SystemTime::now());
        let drawn_changed = read == Ok(true);
        // A read that failed leaves the charts older than a watch that failed does, so its error
        // shows first.
        let error = read.err().or(watched.err());
        let error_changed = chart.error != error;
        chart.error = error;

        if drawn_changed {
            self.rebuild();
        }
        if drawn_changed || error_changed {
            cx.notify();
        }
    }

    /// Has the files read for the charts the last frame drew, those in view, and for the widest
    /// of their plots, in the display's pixels at the window's scale, at once where they were
    /// read for others. A frame that drew no chart, such as one of the settings, and a width no
    /// pixel count holds leave what the files are read for.
    pub(crate) fn files_chart_measure(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        let drawn = self.plots.drawn_ids();
        if !drawn.is_empty() {
            chart.shown = Some(drawn);
        }
        let width = self.plots.widest(cx).map(f32::from);
        if let Some(pixels) =
            width.and_then(|width| (width * window.scale_factor()).round().to_u32())
        {
            chart.plot_pixels = pixels.max(1);
        }
        if !chart.read_for_frame() {
            cx.defer_in(window, |page, _, cx| page.files_chart_read(cx));
        }
    }

    /// Times the second the last changed read drew to this frame, which draws it at `rendered`.
    pub(crate) fn files_chart_rendered(&mut self, rendered: SystemTime) {
        if let Some(chart) = &mut self.files_chart {
            chart.rendered(rendered);
        }
    }

    /// Why the charts the files drew may not be current, none where it is.
    pub(crate) fn files_chart_error(&self) -> Option<&FilesError> {
        self.files_chart.as_ref()?.error.as_ref()
    }

    /// How long each second the files' charts drew took to reach them, and why the charts may
    /// not be current, for a timed run's report.
    pub(crate) fn files_chart_report(&self) -> Value {
        self.files_chart
            .as_ref()
            .map_or(Value::Null, FilesChart::report)
    }

    /// Puts the charts the files drew in place of the page's own, over the range the page shows
    /// laid against the files' newest second.
    pub(crate) fn files_chart_splice(&mut self) {
        let route = self.files_chart_route();
        let Some(chart) = &self.files_chart else {
            return;
        };
        // Charts drawn for another page wait for the read of this one.
        if route != Some(chart.route) {
            return;
        }

        let mut panels = chart.panels.clone();
        if let Some(anchor) = self.files_anchor() {
            let window = self.range.window(anchor);
            for panel in panels.iter_mut().filter(|panel| panel.window.is_some()) {
                zoom_panel(panel, window);
            }
        }
        // The files' charts draw whether or not the recording `--recording` names gave the page
        // a reading, and a page's charts of the whole Mac come before its charts by App.
        for (index, panel) in panels.into_iter().enumerate() {
            match self.panels.iter_mut().find(|place| place.id == panel.id) {
                Some(place) => *place = panel,
                None => self.panels.insert(index.min(self.panels.len()), panel),
            }
        }
    }

    /// The readings of the newest second the files' charts drew, keyed as the worker's summary of
    /// a second keys them, which the page's readouts read in place of its own: none where the
    /// files draw none of the page's charts, and none before they first read for the page.
    pub(crate) fn files_summary(&self) -> Option<&Value> {
        let route = self.files_chart_route()?;
        let chart = self.files_chart.as_ref()?;
        if route != chart.route {
            return None;
        }

        chart.summary.as_ref()
    }

    /// What the range of a page the files draw is laid against, their newest second the charts
    /// drew: none where they draw none of its charts or the charts drew no reading.
    pub(crate) fn files_anchor(&self) -> Option<Anchor> {
        let route = self.files_chart_route()?;
        let chart = self.files_chart.as_ref()?;
        if route != chart.route {
            return None;
        }

        let newest = newest_end(&chart.points)? - 1;
        Some(Anchor {
            selected: newest,
            context_last: newest,
            reach_seconds: chart.reach_seconds(),
        })
    }

    /// How many seconds up to the newest they hold the files the page draws from reach back,
    /// none where they draw none of its charts.
    pub(crate) fn files_reach_seconds(&self) -> Option<u64> {
        let route = self.files_chart_route()?;
        let chart = self.files_chart.as_ref()?;
        if route != chart.route {
            return None;
        }

        Some(chart.reach_seconds())
    }

    /// The heatmap of the logical CPUs the files' CPU page drew, which the page shows in place
    /// of its own: none where the files draw no CPU page, and none before they first read for it.
    pub(crate) fn files_cpu_history(&self) -> Option<&Arc<Presentation<CPUHistory>>> {
        self.files_cores()?.heatmap.as_ref()
    }

    /// The bars of the newest reading of the heatmap the files drew, which the CPU page shows in
    /// place of its own, as `files_cpu_history` is shown.
    pub(crate) fn files_cpu_detail(&self) -> Option<&CPUActivity> {
        self.files_cores()?.activity.as_ref()
    }

    /// What the files' CPU page drew of its logical CPUs, none where the files draw no CPU page.
    fn files_cores(&self) -> Option<&FilesCores> {
        let route = self.files_chart_route()?;
        let chart = self.files_chart.as_ref()?;
        if route != "cpu" || route != chart.route {
            return None;
        }

        Some(&chart.cores)
    }

    /// The page whose charts the files draw, none where they draw none: Overview, CPU, Memory
    /// or GPU in a window macOS shows, from the moment macOS reports it shown until it reports
    /// it hidden, while it names no second, since the files' charts follow their newest second
    /// alone. A held second is a second the page names, so a page that holds one draws its own.
    /// The files are the live Mac of a test build given `--files`, whatever its reader of the
    /// recording `--recording` names, which that build opens read-only, reads.
    fn files_chart_route(&self) -> Option<&'static str> {
        if !self.presence.visible() || self.request.second.is_some() {
            return None;
        }

        FILES_ROUTES
            .into_iter()
            .find(|route| *route == self.request.route)
    }
}

/// The files the charts read, what they read of them and the charts they drew.
pub(super) struct FilesChart {
    recording: PathBuf,
    reader: Reader,
    /// The page whose lines `points` holds and whose charts `panels` are.
    route: &'static str,
    /// The range `panels` show.
    range: Range,
    /// How far back the files keep readings, as their retention period read before `points`,
    /// none before the first read and where the recording had no directory.
    retention_seconds: Option<u64>,
    points: Points,
    /// The width of the widest plot the page drew, in the display's pixels, which the charts read
    /// the widest span no wider than one pixel's time of. The Overview's at the default window
    /// before a frame measured one.
    plot_pixels: u32,
    /// The plot width the last read read for.
    read_pixels: u32,
    /// The ids of the charts the last frame that drew one drew, those in view, whose lines alone
    /// the charts read. None before a frame drew one, and then every chart of the page reads.
    shown: Option<BTreeSet<String>>,
    /// The charts the last read read for, as `shown` named them.
    read_shown: Option<BTreeSet<String>>,
    /// The lines `points` hold.
    lines: Vec<Line>,
    /// The charts of the last read, none before it.
    panels: Vec<Rc<Panel>>,
    /// The reader of the seconds the readouts read, apart from the charts' reader, since a read
    /// of other lines reads the sealed minutes again.
    readouts_reader: Reader,
    /// The readouts' lines of the seconds of the charts' newest point.
    readouts: Points,
    /// What the readouts read of the newest second the last read drew, keyed as the worker's
    /// summary of a second keys them, none before the first read of the page.
    summary: Option<Value>,
    /// The CPU page's heatmap and bars, which read nothing on another page.
    cores: FilesCores,
    /// What wakes the page when the files change, none before the app gives it.
    signal: Option<Signal>,
    /// The watch on the files while the page draws the charts from them, none otherwise, and none
    /// before the recording process has made them.
    watch: Option<FilesWatch>,
    /// The second the last read made the charts' newest, until a frame draws it.
    drawn: Option<Drawn>,
    timings: FilesTimings,
    error: Option<FilesError>,
}

/// Why the charts the files drew may not be current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesError {
    Read(ReadError),
    /// The watch on the files could not begin, or stopped.
    Watch(io::ErrorKind),
    /// The clock, or the drawing of the charts, failed.
    Chart(String),
}

impl fmt::Display for FilesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(ReadError::Refused) => {
                formatter.write_str("The recording's files hold bytes that fail their checks")
            }
            Self::Read(ReadError::Unreadable(kind)) => {
                write!(formatter, "The recording's files could not be read: {kind}")
            }
            Self::Watch(kind) => {
                write!(
                    formatter,
                    "The recording's files could not be watched: {kind}"
                )
            }
            Self::Chart(message) => formatter.write_str(message),
        }
    }
}

/// The newest second a read drew, and when the watch last saw the files change before it.
struct Drawn {
    /// When the tick that took the second's readings took them.
    wall_ns: u64,
    /// None where no watch has seen the files change.
    changed_ns: Option<u64>,
}

impl Drawn {
    /// The timing of this second, drawn by a frame at `rendered_ns`. A change the watch saw
    /// before the second's tick was another second's append, so the times are none, and a frame
    /// the clock places before the change has no draw time.
    fn timing(&self, rendered_ns: u64) -> FilesTiming {
        let changed_ns = self
            .changed_ns
            .filter(|&changed_ns| changed_ns >= self.wall_ns);
        FilesTiming {
            second: self.wall_ns / NANOSECONDS_PER_SECOND,
            append: changed_ns.map(|changed_ns| Duration::from_nanos(changed_ns - self.wall_ns)),
            draw: changed_ns
                .and_then(|changed_ns| rendered_ns.checked_sub(changed_ns))
                .map(Duration::from_nanos),
        }
    }
}

impl FilesChart {
    fn new(recording: PathBuf) -> Self {
        Self {
            recording,
            reader: Reader::new(),
            route: "overview",
            range: Range::History,
            retention_seconds: None,
            points: Points::new(&page_lines("overview", Shown::Every)),
            plot_pixels: OVERVIEW_PLOT_PIXELS,
            read_pixels: OVERVIEW_PLOT_PIXELS,
            shown: None,
            read_shown: None,
            lines: page_lines("overview", Shown::Every),
            panels: Vec::new(),
            readouts_reader: Reader::new(),
            readouts: Points::new(&readout_lines()),
            summary: None,
            cores: FilesCores::new(),
            signal: None,
            watch: None,
            drawn: None,
            timings: FilesTimings::new(),
            error: None,
        }
    }

    /// Takes what wakes the page when the files change.
    fn wake_with(&mut self, signal: Signal) {
        self.signal = Some(signal);
    }

    /// Lets go of the watch on the files, so their appends wake nothing, since a page that draws
    /// no charts from them keeps no watch on them.
    fn watch_let_go(&mut self) {
        self.watch = None;
    }

    /// Whether a watch follows the files, so its wake reads them as they change.
    fn watch_follows(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.failure().is_none())
    }

    /// Keeps a watch on the files where the app gave the page a wake: begins one where none
    /// runs, and lets go of one that stopped, saying why, so the next tick begins another.
    fn watch_keep(&mut self) -> Result<(), FilesError> {
        let Some(signal) = &self.signal else {
            // A page the app gives no wake reads the files at its ticks alone.
            return Ok(());
        };
        if let Some(watch) = &self.watch {
            let Some(failure) = watch.failure() else {
                return Ok(());
            };
            let error = FilesError::Watch(failure.kind());
            self.watch = None;
            return Err(error);
        }

        match FilesWatch::start(&self.recording, Arc::clone(signal)) {
            Ok(watch) => {
                self.watch = Some(watch);
                Ok(())
            }
            // The recording process makes the files once it starts, and a later tick watches
            // them.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(FilesError::Watch(error.kind())),
        }
    }

    /// Reads the seconds of the files the charts of page `route` show over `range` up to `now`,
    /// and draws the page's charts of them over the range up to the newest second they hold,
    /// reading only the lines that page draws. Whether the charts changed.
    fn read(
        &mut self,
        route: &'static str,
        range: Range,
        now: SystemTime,
    ) -> Result<bool, FilesError> {
        if self.route != route {
            self.route = route;
            self.panels = Vec::new();
            self.summary = None;
            self.cores = FilesCores::new();
        }
        self.read_shown.clone_from(&self.shown);
        let lines = page_lines(route, self.read_charts());
        if lines != self.lines {
            self.points = Points::new(&lines);
            self.lines = lines;
        }
        self.range = range;
        self.retention_seconds = retention_seconds(&self.recording)?;
        let newest_wall_ns_before = self.newest_wall_ns();
        let now_second = now
            .duration_since(UNIX_EPOCH)
            .map_err(|error| FilesError::Chart(format!("Clock unavailable: {error}")))?
            .as_secs();
        let seconds = self.range_seconds(now_second);
        self.read_pixels = self.plot_pixels;
        self.reader
            .read(
                &self.recording,
                seconds.clone(),
                self.read_pixels,
                &mut self.points,
            )
            .map_err(FilesError::Read)?;

        let drawn = newest_end(&self.points).map_or(seconds, |end| self.range_seconds(end - 1));
        let panels = page_panels(route, &self.points, drawn, self.read_charts())
            .map_err(FilesError::Chart)?;
        let summary = self.readouts_read(now_second)?;
        let cores_changed = route == "cpu" && self.cores.read(&self.recording, now_second)?;
        let changed =
            self.panels != panels || self.summary.as_ref() != Some(&summary) || cores_changed;
        self.panels = panels;
        self.summary = Some(summary);
        // A second is timed once, when it first becomes the charts' newest, since a later
        // change to the files was another second's.
        if let Some(wall_ns) = self.newest_wall_ns()
            && newest_wall_ns_before
                .is_none_or(|newest_wall_ns_before| newest_wall_ns_before < wall_ns)
        {
            self.drawn = Some(Drawn {
                wall_ns,
                changed_ns: self.watch.as_ref().and_then(FilesWatch::changed_ns),
            });
        }
        Ok(changed)
    }

    /// What the readouts read of the newest second the charts drew, the newest of the seconds of
    /// their newest point up to `now_second`, keyed as the worker's summary of a second keys
    /// them. Every reading is none where the charts drew no point. A point that spans ten
    /// minutes or an hour has its newest second in its newest minute unless the run stopped, so
    /// the readouts read that minute, and the whole span only where the minute holds no reading.
    fn readouts_read(&mut self, now_second: u64) -> Result<Value, FilesError> {
        let (Some(newest), Some(end)) =
            (self.points.count().checked_sub(1), newest_end(&self.points))
        else {
            return Ok(readout_summary_of(None, |_| None));
        };
        let first = self.points.wall_second(newest);
        let last = end.min(now_second + 1);
        let newest_minute = ((last - 1) / 60 * 60).max(first);

        self.readouts_reader
            .read_seconds(&self.recording, newest_minute..last, &mut self.readouts)
            .map_err(FilesError::Read)?;
        if self.readouts.count() == 0 && newest_minute > first {
            self.readouts_reader
                .read_seconds(&self.recording, first..last, &mut self.readouts)
                .map_err(FilesError::Read)?;
        }
        Ok(match self.readouts.count().checked_sub(1) {
            Some(newest) => readout_summary(&self.readouts, newest),
            None => readout_summary_of(None, |_| None),
        })
    }

    /// The charts the last read read for.
    fn read_charts(&self) -> Shown<'_> {
        self.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn)
    }

    /// Whether the last read read for the charts and the plot width the last frame drew.
    fn read_for_frame(&self) -> bool {
        self.read_shown == self.shown && self.read_pixels == self.plot_pixels
    }

    /// The seconds of the range the charts show where `last` is the newest second.
    fn range_seconds(&self, last: u64) -> std::ops::Range<u64> {
        let anchor = Anchor {
            selected: last,
            context_last: last,
            reach_seconds: self.reach_seconds(),
        };
        let TimeWindow { first, span } = self.range.window(anchor);
        first..first + span
    }

    /// How many seconds up to the newest they hold the files reach back: their retention period,
    /// or the hour the viewer loads before it reads.
    fn reach_seconds(&self) -> u64 {
        self.retention_seconds.unwrap_or(LOADED_SECONDS)
    }

    /// When the tick took the newest readings the last read gave, none where it gave none. The
    /// readouts read the seconds of the charts' newest point one by one, so their newest reading
    /// is the charts' newest, which a point of a span does not name.
    fn newest_wall_ns(&self) -> Option<u64> {
        let newest = self.readouts.count().checked_sub(1)?;
        Some(self.readouts.place(newest).wall_ns)
    }

    /// Times the second the last changed read drew to the frame that draws it at `rendered`.
    fn rendered(&mut self, rendered: SystemTime) {
        let Some(drawn) = self.drawn.take() else {
            return;
        };

        match rendered_ns(rendered) {
            Ok(rendered_ns) => self.timings.push(drawn.timing(rendered_ns)),
            Err(error) => self.error = Some(error),
        }
    }

    /// How long each second the charts drew took to reach them, and why the charts may not be
    /// current.
    fn report(&self) -> Value {
        let mut report = self.timings.report();
        report["error"] = self.error.as_ref().map(ToString::to_string).into();
        report
    }
}

/// The retention period of the files of `recording`, none where the recording has no directory
/// yet. The files keep every reading where the period does not read, as their reader takes it,
/// so they then reach back as far as a recording may keep.
fn retention_seconds(recording: &Path) -> Result<Option<u64>, FilesError> {
    let root = match Directory::open(recording) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FilesError::Read(ReadError::of(&error))),
    };
    let period = RetentionPeriod::read(&root);
    Ok(Some(period.map_or(
        RetentionPeriod::SECONDS_MAX,
        RetentionPeriod::seconds,
    )))
}

/// When a frame drew the charts, in nanoseconds since the epoch.
fn rendered_ns(rendered: SystemTime) -> Result<u64, FilesError> {
    let rendered = rendered
        .duration_since(UNIX_EPOCH)
        .map_err(|error| FilesError::Chart(format!("Clock unavailable: {error}")))?;
    u64::try_from(rendered.as_nanos())
        .map_err(|error| FilesError::Chart(format!("Clock unavailable: {error}")))
}
