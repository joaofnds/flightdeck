//! The charts of the pages a window given `--files` draws from the recording's files, each of
//! `FILES_ROUTES`.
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
use recording_files::apps::KeyKind;
use recording_files::level::{Level, level_for};
use recording_files::lines::Line;
use recording_files::read::{
    Points, Question, Reader, ReadingName, Temperatures, recording_check, retained_window,
};
use serde_json::Value;

use super::hold::Hold;
use super::{LiveDashboard, Presence, zoom_panel};
use crate::chart_axes::TimeWindow;
use crate::data::Panel;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::files::CoreRead;
use crate::live_cpu_history::{CONTEXT_SECONDS, CPUHistory};
use crate::live_executables::Executable;
use crate::live_graphs::{Graphs, shipped};
use crate::live_hover::{Preview, Target};
use crate::live_projection::files_projection::{
    AppColors, GPU_DRIVER_DETAILS, PageOf, files_whole_spans,
};
use crate::live_projection::{
    APP_LIST_ROUTE, BesideLines, BoardLeaders, BoardTable, COMPUTER_ROUTE, ChosenGroups,
    EVERYTHING_ROUTE, FILES_ROUTES, OVERVIEW_PLOT_PIXELS, OwnersDrawn, Shown, TableListed,
    app_measures_join, board_ranked, files_point_index, files_point_seconds, newest_end,
    page_app_groups, page_app_measures, page_app_totals, page_apps, page_group_measures,
    page_lines, page_panels, readout_app_measures, readout_lines, readout_summary,
    readout_summary_of,
};
use crate::live_rankings::TopApps;
use crate::live_request::{AppKey, Request};
use crate::live_sensors::SensorsListed;
use crate::live_source_mode::SourceMode;
use crate::time_range::{Anchor, Range};
use app_list::{AppList, second_app_list};
use board_owners::BoardOwners;
use board_rest::BoardRest;
use cores::{CoresDrawn, FilesCores};
use executables::{readout_group_measures, second_executables};
pub(crate) use rankings::page_app_key;
use rankings::{SecondApps, files_app_key, second_apps};
use timings::{FilesTiming, FilesTimings};
use watch::{FilesWatch, Signal};

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
/// How far the files' newest reading trails the clock's second while they follow the Mac, since
/// the tick of a second lands in them during the next.
const NEWEST_TRAIL_SECONDS: u64 = 1;
/// A window reaches back at most a week unless a controlled session opts in.
const HISTORY_DAYS: usize = 7;
const EXTENDED_DAYS: usize = if cfg!(feature = "automation") {
    90
} else {
    HISTORY_DAYS
};

fn history_limit(days: usize) -> u64 {
    assert!(days <= EXTENDED_DAYS);
    let Ok(days) = u64::try_from(days) else {
        unreachable!("at most ninety days fit in a day count");
    };
    days * 86_400
}

/// A summary merges overlapping runs. Allow for the preceding second and both
/// partial spans even when the display has more pixels than the chart has slots.
fn chart_level(seconds: u64, pixels: u32) -> Level {
    let preferred = level_for(seconds, pixels);
    for level in Level::ALL {
        let spans = (seconds + NEWEST_TRAIL_SECONDS).div_ceil(level.span_seconds()) + 1;
        if level >= preferred
            && usize::try_from(spans).is_ok_and(|count| count <= crate::data::LIVE_SAMPLE_LIMIT)
        {
            return level;
        }
    }
    unreachable!("even ninety days fit in hourly spans");
}

/// The longest range whose every second a board reads. Reading them costs little so far, and an
/// App that starts or stops keeps its second.
const BOARD_SECONDS_MAX: u64 = 1_800;

/// What a board of charts `points_wide` reads: spans no wider than the time one point of its
/// widest chart stands for. A board ranks every App under four measures each second, and finer
/// spans would cost more to rank without a difference in what it draws.
fn board_level(seconds: u64, points_wide: u32) -> Level {
    let finest = chart_level(seconds, u32::MAX);
    if seconds <= BOARD_SECONDS_MAX {
        return finest;
    }
    let drawn = crate::charts::board_span_seconds(seconds, points_wide);
    // An hour's file ranks its Apps by the minute, so spans past one save no reading.
    [Level::Minute, Level::TenSeconds]
        .into_iter()
        .find(|level| level.span_seconds() <= drawn)
        .map_or(finest, |level| level.max(finest))
}

/// The level after `level`, none after the coarsest.
fn coarser(level: Level) -> Option<Level> {
    Level::ALL.into_iter().find(|coarser| *coarser > level)
}

#[path = "live_files_app_list.rs"]
mod app_list;
#[cfg(test)]
#[path = "live_files_app_list_tests.rs"]
mod app_list_tests;
#[cfg(test)]
#[path = "live_files_apps_tests.rs"]
mod apps_tests;
#[cfg(test)]
#[path = "live_board_input_tests.rs"]
mod board_input_tests;
#[path = "live_board_owners.rs"]
mod board_owners;
#[path = "live_board_programs.rs"]
pub(crate) mod board_programs;
#[path = "live_board_rest.rs"]
mod board_rest;
#[cfg(test)]
#[path = "live_board_rest_tests.rs"]
mod board_rest_tests;
#[cfg(test)]
#[path = "live_files_computer_tests.rs"]
pub(crate) mod computer_tests;
#[path = "live_files_cores.rs"]
mod cores;
#[cfg(test)]
#[path = "live_files_everything_tests.rs"]
mod everything_tests;
#[path = "live_incident.rs"]
mod incident;
pub(crate) use incident::Wanted;
#[cfg(test)]
#[path = "live_files_unread_apps_tests.rs"]
mod unread_apps_tests;
#[path = "live_files_work.rs"]
mod work;
use board_programs::{BoardPrograms, ProgramsAsked};
pub(super) use incident::IncidentReads;
#[path = "live_files_executables.rs"]
mod executables;
#[cfg(test)]
#[path = "live_files_executables_tests.rs"]
mod executables_tests;
#[cfg(test)]
#[path = "live_files_groups_tests.rs"]
mod groups_tests;
#[cfg(test)]
#[path = "live_files_hold_tests.rs"]
mod hold_tests;
#[cfg(test)]
#[path = "live_files_hover_tests.rs"]
mod hover_tests;
#[cfg(test)]
#[path = "live_files_open_tests.rs"]
mod open_tests;
#[path = "live_files_rankings.rs"]
mod rankings;
#[path = "live_files_readings.rs"]
mod readings;
#[cfg(test)]
#[path = "live_files_readings_tests.rs"]
mod readings_tests;
#[cfg(all(test, feature = "automation"))]
#[path = "live_files_resume_tests.rs"]
mod resume_tests;
#[cfg(test)]
#[path = "live_files_retention_tests.rs"]
mod retention_tests;
#[cfg(test)]
#[path = "live_files_self_tests.rs"]
mod self_tests;
#[cfg(test)]
#[path = "live_files_chart_tests.rs"]
mod tests;
#[path = "live_files_timings.rs"]
mod timings;
#[cfg(test)]
#[path = "live_files_view_tests.rs"]
mod view_tests;
#[path = "live_files_watch.rs"]
mod watch;

impl LiveDashboard {
    /// The page `route` of a window, which draws its pages from the files of `recording` while it
    /// follows the newest second `clock` gives, and quits after `seconds` where a timed run
    /// gives them.
    pub(crate) fn new_from_files(
        route: String,
        seconds: Option<u32>,
        recording: PathBuf,
        clock: Clock,
    ) -> Self {
        let mut dashboard = Self::new_idle(Request::of_route(route), seconds);
        let mut chart = FilesChart::new(recording);
        chart.window.clock = clock;
        dashboard.files_chart = Some(chart);
        dashboard.submit();

        dashboard
    }

    /// The page `route` of a window over the saved recording at `recording` alone, with no live
    /// recording behind it, as a reader with no app running has none.
    #[cfg(feature = "automation")]
    pub(crate) fn new_from_saved(route: String, recording: PathBuf) -> Self {
        let mut dashboard = Self::new_idle(Request::of_route(route), None);
        let mut chart = FilesChart::new(recording);
        chart.window.live = None;
        dashboard.files_chart = Some(chart);
        dashboard.submit();

        dashboard
    }

    /// What the files drew the pages with, which a window the user closes keeps for the window
    /// opened again: none where the page draws none from the files.
    pub(super) fn files_window_state(&mut self) -> Option<FilesChart> {
        self.incident.borrow_mut().invalidate();
        self.files_chart.take().map(FilesChart::closed)
    }

    /// The recording whose files draw the pages they draw, the live one or one the user opened:
    /// none where the page draws none from the files.
    pub(crate) fn files_shown_recording(&self) -> Option<&Path> {
        self.files_chart
            .as_ref()
            .map(|chart| chart.recording.as_path())
    }

    /// Where the files' readings come from, the live Mac or a recording the user opened, whichever
    /// page the window shows: none where the files draw none of its pages.
    pub(crate) fn files_source(&self) -> Option<SourceMode> {
        self.files_chart.as_ref().map(FilesChart::source)
    }

    /// Keep the current watch, selection and displayed data until the requested
    /// page has read its own files. A readable root alone can hide a refused day.
    pub(crate) fn files_open(
        &mut self,
        recording: PathBuf,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), String>> {
        let Some(route) = self.files_page_route() else {
            let result = Err("Recording unchanged: unknown page".into());
            assert!(self.native.finish_open());
            self.native.opening_notice(&result);
            return gpui::Task::ready(result);
        };
        let Some(chart) = &mut self.files_chart else {
            unreachable!("only a window the files draw opens their recording");
        };

        let mut next = chart.prepare_open(recording.clone());
        let range = self.range.for_another_recording();
        let job = work::open_job(chart, &mut next, route, range);
        let executor = cx.background_executor().clone();
        let settings = self.settings.open;
        let worker = cx.background_executor().spawn(async move {
            recording_check(&recording).map_err(files_open_refusal)?;
            let finished = job.run(executor);
            let period = settings.then(|| {
                crate::live_settings_retention::open_settings_retention_files_period(&recording)
            });
            Ok((finished, period))
        });

        cx.spawn(async move |view, cx| {
            let result = worker.await;
            let Some(view) = view.upgrade() else {
                return Err("Recording unchanged: window closed".into());
            };
            view.update(cx, |page, cx| {
                let result = if page.native.finish_open() {
                    result.and_then(|(finished, period)| {
                        finished.opened(&mut next)?;
                        let Some(chart) = &mut page.files_chart else {
                            return Err("Recording unchanged: window closed".into());
                        };

                        page.incident.borrow_mut().invalidate();
                        std::mem::swap(&mut next.window, &mut chart.window);
                        *chart = next;
                        page.range = range;
                        page.recording_show_newest(period);
                        page.files_app_remember();
                        let controls = incident::GroupControls::of(page);
                        if let Some(chart) = &mut page.files_chart {
                            chart.controls = Some(controls);
                        }
                        page.rebuild();
                        Ok(())
                    })
                } else {
                    Err("Recording unchanged: the page changed".into())
                };
                page.native.opening_notice(&result);
                cx.notify();
                result
            })
        })
    }

    /// Draws the pages the files draw from the files of the live recording the window opened
    /// over again, in place of those of a recording the user opened.
    pub(crate) fn files_live_again_reopen(&mut self) {
        let Some(chart) = &mut self.files_chart else {
            unreachable!("only a window the files draw opens their live recording again");
        };

        // A window that opened over no live recording keeps the saved one it shows.
        let Some(live) = chart.window.live.clone() else {
            return;
        };

        self.incident.borrow_mut().invalidate();
        chart.reopen(live);
        self.range = self.range.for_another_recording();
    }

    /// Draws the pages the files draw with `chart`, what the closed window drew them with, before
    /// the window opened again makes its first request.
    pub(super) fn files_restore(&mut self, chart: Option<FilesChart>) {
        assert!(self.files_chart.is_none());
        self.files_chart = chart;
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
    /// as they change. A page the charts were not drawn for, a read that failed and has rested,
    /// or charts or a plot width the last frame drew that they were not read for, reads them at
    /// once, since the files may not change for a while.
    pub(crate) fn files_chart_tick(&mut self, cx: &mut Context<Self>) {
        if self.settings.open {
            return;
        }
        if self.files_chart_route().is_none() {
            if let Some(chart) = &mut self.files_chart {
                chart.watch_let_go();
            }
            if self.presence.visible() {
                self.check_inspection_retention(cx);
            }
            return;
        }
        let now = cx.background_executor().now();
        if let Some(chart) = &mut self.files_chart
            && chart.work.long_begins(now)
        {
            cx.notify();
        }
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        // The worker borrows the watch until it replies, so a read slower than this tick would
        // otherwise be asked for again by each, without end. The preview already requested a
        // frame, and a poll before that frame must not put its selection behind a file read.
        let current = self.files_loading()
            || self.files_chart_shown().is_some_and(|chart| {
                chart.watch_follows()
                    && (chart.read_for_frame(&chosen) || self.preview_read_pending(chart.route))
            });
        let retry = self
            .incident
            .borrow_mut()
            .retry_failed(std::time::Instant::now());
        if current {
            if retry {
                self.incident_request(cx);
            }
            return;
        }

        self.files_chart_read(cx);
    }

    /// An opening window can draw before macOS reports it shown. Ask for a frame
    /// so the next draw reads every change since the opening read, even if the
    /// recording stops here. A hidden window still waits for the next show.
    pub(crate) fn files_chart_wake(&mut self, cx: &mut Context<Self>) {
        if self.settings.open || self.presence == Presence::Opening {
            if let Some(chart) = &mut self.files_chart
                && !chart.opening_wake
            {
                chart.opening_wake = true;
                cx.notify();
            }
        } else {
            self.files_chart_read(cx);
        }
    }

    /// Makes the next draw read the files, whatever the charts were last read for, and draw them
    /// even where they answer as before, since the page kept none of its charts.
    #[cfg(feature = "automation")]
    pub(crate) fn files_chart_unread(&mut self) {
        if let Some(chart) = &mut self.files_chart {
            chart.opening_wake = true;
            chart.panels = Vec::new();
        }
    }

    /// Queue the latest controls. Wake the window to show pending selections.
    /// The worker requests another frame only when the answer changed.
    pub(crate) fn files_chart_read(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(route) = self.files_chart_route() else {
            return false;
        };

        // A frame before the reply to a page that shows what it was asked for would be the same
        // frame again, once a second.
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let shown = self
            .files_chart_shown()
            .is_some_and(|chart| chart.read_since_hidden && chart.read_for_frame(&chosen));
        let changed = self.files_schedule(route, true, cx);
        self.incident_request(cx);
        if changed && !shown {
            cx.notify();
        }
        changed
    }

    fn preview_read_pending(&self, route: &str) -> bool {
        self.preview_awaiting_reply()
            && (route != APP_LIST_ROUTE
                || (self.request.executable.is_none() && self.picker != Some(super::Picker::App)))
    }

    fn files_schedule(
        &mut self,
        route: &'static str,
        refresh: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.native.opening() {
            if let Some(chart) = &mut self.files_chart {
                chart.opening_wake = true;
            }
            return false;
        }
        // A watch wake can read before either the timer or the first shown frame.
        if !self.files_chart_read_since_hidden()
            && let Some(preview) = self.preview.take()
        {
            self.hover_ended(&preview);
        }

        let preview = self.preview_read_pending(route);
        let controls = incident::GroupControls::of(self);
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        if let Some(chart) = &mut self.files_chart {
            if !chart.read_since_hidden && chart.last_read != LastRead::Pending {
                // A wake before the first frame just requests that frame.
                return refresh || self.files_chart_read_page(cx, route);
            }
            // An append can also arrive between a move and its frame. Show
            // that second from the plot while the worker reads the append.
            if (!refresh || preview)
                && chart.pending.is_none()
                && chart.select_in_range(route, &chosen, preview)
            {
                if route == APP_LIST_ROUTE {
                    self.incident.borrow_mut().clear_selection();
                }
                // The plot gives immediate feedback. Check access, boot facts
                // and the preceding CPU interval once the preview settles.
                let defer =
                    preview && !refresh && chart.watch_follows() && chart.read_for_frame(&chosen);
                self.rebuild();
                if defer {
                    self.check_after_preview(route, cx);
                    return true;
                }
            } else {
                chart.begin_page_update(route, &chosen, controls, &self.incident.borrow());
            }
        }
        self.schedule_page(route, refresh, cx)
    }

    fn publish_page(&mut self, route: &'static str, finished: work::Finished) -> bool {
        let controls = incident::GroupControls::of(self);
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let Some(chart) = &mut self.files_chart else {
            return false;
        };

        let mut prior = chart.group_before_read(route, &chosen, controls, &self.incident.borrow());
        let previous = chart.last_read;
        let inputs = chart.coverage_inputs();
        let (directories_changed, watched, read) = finished.publish(chart);
        let preview = chart.range_readout;
        let inputs_changed = directories_changed || inputs != chart.coverage_inputs();
        if inputs_changed {
            // A replacement or expiry can change a held query's rows without
            // changing the selection or latest sample.
            self.incident.borrow_mut().invalidate();
            prior = None;
        }
        let drawn_changed =
            inputs_changed || read == Ok(true) || chart.last_read != previous || prior.is_some();
        let failure = read.as_ref().err().map(ToString::to_string);
        // A read that failed leaves the charts older than a watch that failed does, so its error
        // shows first.
        let error = read.as_ref().err().cloned().or(watched.err());
        let error_changed = chart.error != error;
        chart.error = error;

        if read.is_ok() && self.incident_wait(prior) {
            if let Some(error) = self.incident_failure() {
                self.files_chart_read_shown(Some(error));
            }
            self.rebuild();
            return true;
        }

        if read.is_err() && drawn_changed {
            // The window keeps its own panels and inspector. A failed read
            // must not put yesterday's plot under an empty or failed readout.
            self.panels.clear();
            self.install_loading_panels();
            self.refresh_chart_inspector();
            self.app_list.shown = None;
        }
        let remembered = self.files_app_remember();
        let shown_read = if preview || (read.is_ok() && self.incident_loading()) {
            false
        } else {
            self.files_chart_read_shown(failure.or_else(|| self.incident_failure()))
        };
        if drawn_changed || remembered {
            self.rebuild();
        }

        drawn_changed || remembered || error_changed || shown_read
    }

    /// Whether the files were read since macOS last hid the window, so the charts hold no second
    /// older than those the files held when it showed again.
    pub(crate) fn files_chart_read_since_hidden(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.read_since_hidden)
    }

    /// Takes macOS's report that it hid the window, after which the charts hold the seconds of
    /// the files before the hide until the files are read again.
    pub(crate) fn files_chart_hidden(&mut self) {
        self.incident.borrow_mut().invalidate();
        if let Some(chart) = &mut self.files_chart {
            chart.pending = None;
            chart.work = work::Queue::default();
            chart.read_since_hidden = false;
        }
    }

    /// Settings covers the old page. Retire its worker and its readings before
    /// a return can expose a hold or peak outside the shorter period.
    pub(crate) fn files_retention_shortened(&mut self) {
        self.files_chart_hidden();
        if let Some(chart) = &mut self.files_chart {
            chart.last_read = LastRead::Pending;
        }
        self.clear_readings();
        self.app_list.shown = None;
        self.install_loading_panels();
        self.rebuild();
    }

    /// Completes the reading of the second the files just read for, which brings its readings,
    /// or with the read's `failure` where it failed: the hover's, whose timing it ends, or else
    /// the hold's. Whether a hover or a hold waited on it.
    fn files_chart_read_shown(&mut self, failure: Option<String>) -> bool {
        if let Some(hover) = &mut self.preview {
            if hover.complete {
                if hover.failure == failure {
                    return false;
                }
                hover.failure = failure;
                return true;
            }
            hover.complete = true;
            hover.failure = failure;
            self.hover_timed();
            return true;
        }
        let Some(hold) = &mut self.hold else {
            return false;
        };
        if hold.reading.complete && hold.reading.failure == failure {
            return false;
        }

        hold.reading.complete = true;
        hold.reading.failure = failure;
        true
    }

    /// Keeps as the page's choice the App whose totals the files drew where the page chose none,
    /// so the chosen App keeps its key as the Apps reorder or it exits. Whether it took one.
    fn files_app_remember(&mut self) -> bool {
        if self.request.app.is_some() {
            return false;
        }
        self.request.app = self.files_chart_shown().and_then(|chart| chart.app.clone());

        self.request.app.is_some()
    }

    /// Reconcile the displayed reading before layout. A newly visible plot
    /// can ask for more series once layout tells us which plots were drawn.
    pub(crate) fn files_chart_measure(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(route) = self.files_page_route() {
            // The first frame after a retarget must not put a new cursor over
            // the old values or links. Plot geometry alone can wait for layout.
            let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
            let read = self.files_chart.as_ref().is_some_and(|chart| {
                chart.read_since_hidden
                    && chart.route == route
                    && chart.read_for_selection(&chosen)
                    && chart.programs_asked == self.programs_asked()
                    && chart.table_listed == self.table_listed()
                    && chart.sensors_listed == self.sensors_listed()
                    && chart.app_colors.board_singled() == self.board_singled()
                    && (route != APP_LIST_ROUTE
                        || chart.controls == Some(incident::GroupControls::of(self)))
            });
            if !self.settings.open && (!read || self.incident_needs_check()) {
                self.files_schedule(route, false, cx);
            }
        }

        cx.defer_in(window, Self::files_chart_measure_drawn);
    }

    /// Has the files read for the charts the frame that just ended drew, those in view and the
    /// one whose readings the Data dialog shows wherever its plot lies, and for the widest of
    /// their plots, in the display's pixels at the window's scale, at once where they were read
    /// for others, so a chart that came into view draws its readings in the next frame, which
    /// nothing else may ask for. A frame that drew no chart, such as one of the settings, and a
    /// width no pixel count holds leave what the files are read for.
    fn files_chart_measure_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open {
            return;
        }
        // An error can remove the widest App plot. Reading for that smaller
        // layout can restore the plot and start the same failing read forever.
        // Keep the requested geometry until a tick, wake or selection retries.
        if self.files_read_failed() {
            #[cfg(feature = "automation")]
            self.measure_files_frame_drawn();
            return;
        }
        let route = self.files_page_route();
        let mut drawn = self.plots.drawn_ids();
        drawn.extend(self.board_charts_behind());
        drawn.extend(self.chart_inspector_panel_id().map(str::to_owned));
        let inspected = self.inspected_chart().map(str::to_owned);
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        if let Some(route) = route {
            if !drawn.is_empty() {
                chart.window.drew(route, drawn);
            }
        }
        let width = self.plots.widest(cx).map(f32::from);
        // A board reads as fine as it draws, and its charts place their points by points.
        let scale = if route == Some(EVERYTHING_ROUTE) {
            1.0
        } else {
            window.scale_factor()
        };
        if let Some(pixels) = width.and_then(|width| (width * scale).round().to_u32()) {
            chart.window.plot_pixels = pixels.max(1);
        }

        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        // A read that changes nothing leaves the page as this frame drew it, such as one for a
        // plot width whose spans are those of the width the charts were read for.
        if (chart.read_for_frame(&chosen) && (inspected.is_none() || inspected == chart.inspected))
            || route.is_none_or(|route| !self.files_schedule(route, false, cx))
        {
            #[cfg(feature = "automation")]
            self.measure_files_frame_drawn();
        }
    }

    fn inspected_chart(&self) -> Option<&str> {
        let id = self.chart_inspector_panel_id()?;
        let panel = self.panels.iter().find(|panel| panel.id == id)?;
        if panel.lines.iter().any(|line| line.owner.is_some()) {
            return Some(id);
        }

        let stride = self.files_chart_shown()?.points.level().span_seconds();
        let view = self.view_window()?;
        (!view.first.is_multiple_of(stride) || !view.span.is_multiple_of(stride)).then_some(id)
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

    /// Whether the live recording had no files at the last read, and none before it, as one that is
    /// about to begin. What records it says when it cannot.
    pub(crate) fn files_awaited(&self) -> bool {
        self.source() == SourceMode::Live
            && self.files_newest_second().is_none()
            && matches!(
                self.files_chart_error(),
                Some(FilesError::Read(ReadError::Unreadable(
                    io::ErrorKind::NotFound
                )))
            )
    }

    /// How long each second the files' charts drew took to reach them, and why the charts may
    /// not be current, for a timed run's report.
    pub(crate) fn files_chart_report(&self) -> Value {
        self.files_chart
            .as_ref()
            .map_or(Value::Null, FilesChart::report)
    }

    /// Makes the charts the files drew the page's charts, over the seconds the page shows: the
    /// range laid against the files' newest second, or those the charts showed when the page
    /// held a second. A page the files draw asks its reader nothing, so a chart the files no
    /// longer draw, such as every group's once a group is named, leaves it. The Data table sums
    /// up the charts it is open on again.
    pub(crate) fn files_chart_splice(&mut self) {
        let Some(chart) = self.files_chart_shown() else {
            return;
        };

        let mut panels = chart.panels.clone();
        if let Some(window) = self.view_window() {
            for panel in panels.iter_mut().filter(|panel| panel.window.is_some()) {
                zoom_panel(panel, window);
            }
        }
        self.panels = panels;
        self.refresh_chart_inspector();
    }

    /// The readings of the second the page shows, the second it holds or else the newest second the
    /// files' charts drew, keyed as the summary of a second keys them, which the page's readouts
    /// read: none where the files draw none of the page's charts, and none before they first read
    /// for the page.
    pub(crate) fn files_summary(&self) -> Option<&Value> {
        self.files_chart_shown()?.summary.as_ref()
    }

    /// Keep the published layout while a new pick loads, even if it returns identical data.
    /// Only `files_temperatures` can supply the actual readings for the new selection.
    pub(crate) fn files_temperature_slots(&self) -> usize {
        self.files_chart_shown()
            .and_then(|chart| chart.temperatures())
            .map_or(0, |sample| sample.readings.len())
    }

    /// What each temperature sensor read at the second a board shows. While another second is
    /// read it stays, as every other reading of the board does.
    pub(crate) fn files_board_temperatures(&self) -> Option<&Temperatures> {
        self.files_chart_shown()?.temperatures()
    }

    pub(crate) fn files_temperatures(&self) -> Option<&Temperatures> {
        let chart = self.files_chart_shown()?;
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        if (chart.read_second, chart.read_name) != (chosen.second, chosen.name) {
            return None;
        }

        chart.temperatures()
    }

    /// The Apps the Top apps cards of a page the files draw rank, at the reading the readouts read,
    /// and the name of that reading, at which a picked App opens, or why they rank none, as at a
    /// missed second, which has no App readings. None where the files draw none of the page's
    /// charts or have not read the page yet.
    pub(crate) fn files_top_apps(&self) -> Option<Result<(&TopApps, Target), String>> {
        let Some(apps) = self.files_chart_shown()?.rankings.as_ref() else {
            return Some(Err("App totals unavailable at this observation".into()));
        };
        Some(Ok((&apps.top, Target::of_name(apps.reading))))
    }

    /// The Apps page's list of the Apps of the reading the page shows, in the shape the page lists:
    /// none where the files draw no Apps page, and none before they first read for it.
    pub(crate) fn files_app_list(&self) -> Option<&Value> {
        Some(&self.files_chart_shown()?.app_list.as_ref()?.listed)
    }

    /// The Apps the board lists, none before the files first read them: those of the second the
    /// user points at or picked, and otherwise the means over the range.
    pub(crate) fn files_board_table(&self) -> Option<&BoardTable> {
        let chart = self.files_chart_shown()?;
        let second = chart.board.second.as_ref();
        second
            .filter(|_| self.board_second_named())
            .or(chart.board.range.as_ref())
    }

    /// Whom the charts last read draw in which color, none before the files were read.
    pub(crate) fn files_app_colors(&self) -> Option<&AppColors> {
        Some(&self.files_chart_shown()?.app_colors)
    }

    /// The picker and the count of processes without an App need the full
    /// list. A preview from the plot only knows the selected App.
    pub(crate) fn apps_page_list(&self) -> Option<&Value> {
        if self.files_chart_shown()?.range_readout {
            return None;
        }
        self.files_app_list()
    }

    /// Line `name` of the board's chart `id` at the newest second alone, as the page follows it,
    /// none where the charts draw that second themselves.
    pub(crate) fn files_board_now(&self, id: &str, name: &str) -> Option<&crate::data::Line> {
        if self.board_second_named() || !self.following_live_charts() {
            return None;
        }
        let panels = self.files_chart_shown()?.board_newest.as_ref()?;
        let panel = panels.iter().find(|panel| panel.id == id)?;
        panel.lines.iter().find(|line| line.name == name)
    }

    /// The Apps page's process group table of the App the files drew, at the reading the page
    /// shows: none where the files list no Apps.
    pub(crate) fn files_executables(&self) -> Option<&[Executable]> {
        let chart = self.files_chart_shown()?;
        chart.app_list.as_ref()?;
        Some(&chart.executables)
    }

    /// The status of the page at `now`. Only the files name its newest second, and the charts go
    /// on following it under a hover, so it is judged against the clock. A held page says it is
    /// paused, and a page of a recording the user opened says it is recorded.
    pub(crate) fn files_status_at(&self, now: SystemTime) -> String {
        if self.source() == SourceMode::Recorded {
            return "Recorded".into();
        }
        if self.displayed_pause() {
            return "Paused".into();
        }
        let Some(anchor) = self.files_anchor() else {
            return "No live readings".into();
        };
        super::status_at_newest(anchor.selected, now)
    }

    /// Whether the files drew `panel`, a chart of the page they draw.
    pub(crate) fn files_drew(&self, panel: &Panel) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.panels.iter().any(|drawn| drawn.id == panel.id))
    }

    /// The point of the charts the files drew that shows wall second `second`, the reading
    /// `name` names where they drew readings, and otherwise the newest whose reading or span
    /// holds it: none where none does, and none where the files drew no chart.
    pub(crate) fn files_point_index(
        &self,
        second: u64,
        name: Option<ReadingName>,
    ) -> Option<usize> {
        let chart = self.files_chart_shown()?;
        files_point_index(&chart.points, &chart.panels_seconds, second, name)
    }

    /// Whether the charts the files drew read spans of more than a second, whose points an arrow
    /// step moves between rather than seconds.
    pub(crate) fn files_read_spans(&self) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.points.level() != Level::Second)
    }

    /// The second an arrow step of `delta` points from wall second `shown` shows where the charts
    /// the files drew read spans: the same place in the span of the point `delta` points away,
    /// since each point stands for its whole span (GLOSSARY Point), and from a second no point
    /// shows, the nearest point on that side. Never past the newest second the files hold, and
    /// none where no point lies that way.
    pub(crate) fn files_span_step(&self, shown: u64, delta: i64) -> Option<u64> {
        let chart = self.files_chart_shown()?;
        let spans = |index| files_point_seconds(&chart.points, &chart.panels_seconds, index);
        let shown_index = files_point_index(&chart.points, &chart.panels_seconds, shown, None);
        let (index, offset) = if let Some(index) = shown_index {
            let offset = shown - spans(index)?.start;
            (
                index.checked_add_signed(isize::try_from(delta).ok()?)?,
                offset,
            )
        } else {
            let before = (0..)
                .map_while(spans)
                .take_while(|seconds| seconds.start <= shown)
                .count();
            let index = if delta < 0 {
                before.checked_sub(1)?
            } else {
                before
            };
            (index, 0)
        };
        let seconds = spans(index)?;
        let newest = self.files_newest_second()?;
        Some((seconds.start + offset).min(seconds.end - 1).min(newest))
    }

    /// Keep navigation inside recorded time even when the last plotted span
    /// ends a few seconds beyond the newest tick.
    pub(crate) fn files_anchor(&self) -> Option<Anchor> {
        let chart = self.files_chart_shown()?;
        let newest = self.files_newest_second()?;
        Some(Anchor {
            selected: newest,
            context_last: newest,
            reach_seconds: chart.reach_seconds(),
        })
    }

    /// The second the page's readouts read: the hovered or held second the files last read for,
    /// and otherwise the newest second they read. None where the files draw none of the page's
    /// charts or the readouts read no second.
    pub(crate) fn shown_second(&self) -> Option<u64> {
        let chart = self.files_chart_shown()?;
        match chart.read_second {
            Some(second) => Some(second),
            None => self.files_newest_second(),
        }
    }

    pub(crate) fn files_latest_name(&self) -> Option<ReadingName> {
        self.files_chart_shown()?.latest_name
    }

    pub(crate) fn files_latest_age(&self) -> Option<Duration> {
        let chart = self.files_chart_shown()?;
        self.latest_age((chart.window.clock)())
    }

    /// The current and held ticks can be in different files. Neither is the
    /// representative sample at the beginning of a ten-second span.
    pub(crate) fn files_latest_value(&self, source: (Line, f32)) -> Option<f32> {
        let chart = self.files_chart_shown()?;
        let (_, value) = chart
            .latest_values
            .iter()
            .find(|(line, _)| *line == source.0)?;
        Some((*value)? / source.1)
    }

    pub(crate) fn files_inspected_value(&self, source: (Line, f32)) -> Option<f32> {
        let chart = self.files_chart_shown()?;
        let target = self.reading_target()?;
        if chart.read_name != target.name() || chart.read_second != Some(target.second) {
            return None;
        }
        let seconds = chart.seconds_points();
        let value = match shown_of(seconds, chart.read_second, chart.read_name) {
            Some(index) => seconds.value(index, source.0),
            None => chart.readouts_named_high(source.0),
        };
        Some(value?.to_f32()? / source.1)
    }

    /// The newest second a page the files draw follows, which Pause holds: the second of the
    /// newest reading the last read found, whether or not the readouts read a hovered or held
    /// second instead. None where the files draw none of the page's charts or hold no reading.
    pub(crate) fn files_newest_second(&self) -> Option<u64> {
        let newest_wall_ns = self.files_chart_shown()?.newest_wall_ns?;
        Some(newest_wall_ns / NANOSECONDS_PER_SECOND) // floors to the second it was taken in
    }

    /// The second a recorder that still runs has read by now, which is the one before the clock's.
    /// None over a saved recording, which grows no further.
    pub(crate) fn files_live_second(&self) -> Option<u64> {
        let chart = self.files_chart.as_ref()?;
        if chart.source() != SourceMode::Live {
            return None;
        }
        let now = (chart.window.clock)().duration_since(UNIX_EPOCH).ok()?;
        now.as_secs().checked_sub(1)
    }

    /// Age of the reading, measured from its own timestamp even on a chart of long means.
    pub(crate) fn latest_age(&self, now: SystemTime) -> Option<Duration> {
        let newest = self.files_chart_shown()?.newest_wall_ns?;
        now.duration_since(UNIX_EPOCH)
            .ok()?
            .checked_sub(Duration::from_nanos(newest))
    }

    /// Opt in per controlled window. Never persist this in the user's preferences.
    #[cfg(feature = "automation")]
    pub(crate) fn extend_ranges(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.native.opening() {
            return Err("wait for the recording to open".into());
        }
        let Some(chart) = &mut self.files_chart else {
            return Err("extended ranges need a recording".into());
        };
        chart.window.reach_limit = history_limit(EXTENDED_DAYS);
        self.files_chart_read(cx);
        cx.notify();
        Ok(())
    }

    /// Retention belongs to the recording even as a different page opens.
    pub(crate) fn files_reach_seconds(&self) -> Option<u64> {
        Some(self.files_chart.as_ref()?.reach_seconds())
    }

    /// The days the charts reach back where the recording keeps readings for longer, none where
    /// they reach all of it.
    pub(crate) fn files_reach_cut(&self) -> Option<u64> {
        let chart = self.files_chart.as_ref()?;
        let limit = chart.window.reach_limit;
        let kept = chart.retention_seconds?;
        (kept > limit).then_some(limit / 86_400) // the limit is whole days
    }

    /// The heatmap of the logical CPUs the files' CPU page drew, which the page shows in place
    /// of its own: none where the files draw no CPU page, and none before they first read for it.
    pub(crate) fn files_cpu_history(&self) -> Option<&Arc<CPUHistory>> {
        self.files_cores()?.heatmap.as_ref()
    }

    /// The bars of the reading the files' CPU page shows, which the page shows in place of its
    /// own, as `files_cpu_history` is shown.
    pub(crate) fn files_cpu_detail(&self) -> Option<&CPUActivity> {
        self.files_cores()?.activity.as_ref()
    }

    /// What the files' CPU page drew of its logical CPUs, none where the files draw no CPU page.
    fn files_cores(&self) -> Option<&FilesCores> {
        let chart = self.files_chart_shown()?;
        if chart.route == "cpu" {
            Some(&chart.cores)
        } else {
            None
        }
    }

    /// Keep the label with its plots while another App loads.
    pub(crate) fn displayed_app(&self) -> Option<&AppKey> {
        if self.files_loading() {
            return self.files_chart_shown()?.app.as_ref();
        }
        self.request.app.as_ref()
    }

    /// The charts the files drew for the page shown, none where they draw none of its charts.
    /// Charts drawn for another page are none too, since `switch_route` draws the new page before
    /// the files are read for it, and they wait for that read. So are charts of another
    /// dashboard, and charts whose last read failed, since it left them read in part.
    fn files_chart_shown(&self) -> Option<&FilesChart> {
        let route = self.files_page_route()?;
        self.files_chart.as_ref().filter(|chart| {
            chart.route == route
                && Arc::ptr_eq(&chart.graphs, &self.board.dashboard.graphs)
                && chart.last_read == LastRead::Succeeded
        })
    }

    /// Whether the files' last read for the page shown failed, so the page shows nothing it read
    /// and its status says why.
    pub(crate) fn files_read_failed(&self) -> bool {
        let Some(route) = self.files_page_route() else {
            return false;
        };

        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.route == route && chart.last_read == LastRead::Failed)
    }

    /// Why the files' last read for the page shown failed, for a timed run's report: none where it
    /// succeeded, or where the files draw none of the page.
    #[cfg(feature = "automation")]
    pub(crate) fn files_read_failure(&self) -> Option<String> {
        if !self.files_read_failed() {
            return None;
        }

        self.files_chart_error().map(ToString::to_string)
    }

    /// Whether the files' last read for the page shown has ended, drawn or failed, so a screenshot
    /// of the page shows what the files hold or why it shows none of it.
    #[cfg(feature = "automation")]
    pub(crate) fn files_read_ended(&self) -> bool {
        !self.files_pending() && (self.files_chart_shown().is_some() || self.files_read_failed())
    }

    /// The wall seconds point `index` of the charts the files drew stands for, its reading's second
    /// or its span: none where they drew no such point.
    #[cfg(any(test, feature = "automation"))]
    pub(crate) fn files_point_span(&self, index: usize) -> Option<std::ops::Range<u64>> {
        let chart = self.files_chart_shown()?;
        files_point_seconds(&chart.points, &chart.panels_seconds, index)
    }

    /// The page whose charts the files draw, none where they draw none: one of `FILES_ROUTES` in
    /// a window macOS shows, from the moment macOS reports it shown until it reports it hidden.
    /// The files are the live Mac of a window given `--files`.
    fn files_chart_route(&self) -> Option<&'static str> {
        if !self.presence.visible() || self.inspecting_processes() {
            return None;
        }

        self.files_page_route()
    }

    /// The page the request names where the files draw its charts, one of `FILES_ROUTES`, whether
    /// or not macOS presents the window.
    fn files_page_route(&self) -> Option<&'static str> {
        FILES_ROUTES
            .into_iter()
            .find(|route| *route == self.charts_route())
    }
}

/// What the seconds the charts show are laid against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Laid {
    /// The files' newest second, the range the page picked ending there.
    Newest(Range),
    /// The seconds the charts showed when the page held a second, which they keep while the hold
    /// lasts.
    Held(TimeWindow),
}

/// The Apps a board lists. It keeps those of the range while the page shows a second in it, so
/// they are there the moment the page lets the second go.
#[derive(Default, PartialEq)]
struct BoardTables {
    /// Their means over the range the charts show.
    range: Option<BoardTable>,
    /// Their readings at the second the page shows, none where it shows the newest.
    second: Option<BoardTable>,
    /// The programs of the App that leads the chart the Simple page shows large.
    programs: BoardPrograms,
}

/// The Apps one read of the charts gives.
#[derive(Default)]
struct AppsRead {
    drawn: Vec<OwnersDrawn>,
    /// The Apps a board lists, empty on another page.
    tables: BoardTables,
    /// The App whose programs the page splits, none where it splits none.
    leader: Option<(KeyKind, Vec<u8>)>,
}

/// A board's charts at the newest second alone.
type BoardNewest = Option<Arc<Vec<Panel>>>;

/// What the page chose, as its request and the reading it shows name it: the App, of the App's
/// processes the executable whose group it names, and the second a hover shows or else the one the
/// page holds, with the reading of it a hold names.
struct Chosen<'a> {
    app: Option<&'a AppKey>,
    executable: Option<&'a str>,
    /// The second the page shows, none while it follows the newest second.
    second: Option<u64>,
    /// The reading of the held second the hold names, none where it names the second alone.
    name: Option<ReadingName>,
}

impl<'a> Chosen<'a> {
    fn of(request: &'a Request, hover: Option<&Preview>, hold: Option<&Hold>) -> Self {
        let shown = hover
            .or(hold.map(|hold| &hold.reading))
            .map(|shown| &shown.target);
        Self {
            app: request.app.as_ref(),
            executable: request.executable.as_deref(),
            second: shown.map_or(request.second, |target| Some(target.second)),
            name: shown.and_then(Target::name),
        }
    }
}

/// The process groups of the chosen App whose charts the Apps page draws, as executable filter
/// `executable` names them, every group where it is none.
fn chosen_groups(executable: Option<&str>) -> Result<ChosenGroups, String> {
    let Some(filter) = executable else {
        return Ok(ChosenGroups::Every);
    };

    let name = crate::live_process_history::name_bytes(filter)?;
    Ok(name.map_or(ChosenGroups::Unnamed, ChosenGroups::Named))
}

/// What came of the files' last read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LastRead {
    /// The files have not been read.
    Pending,
    Succeeded,
    /// The read failed, or is under way.
    Failed,
}

/// The files the charts read, what they read of them and the charts they drew.
pub(super) struct FilesChart {
    controls: Option<incident::GroupControls>,
    pending: Option<incident::Pending>,
    /// What the window keeps whichever recording it shows.
    window: FilesWindow,
    /// The charts of the last read, none before it.
    panels: Vec<Rc<Panel>>,
    page: Page,
    work: work::Queue,
}

impl std::ops::Deref for FilesChart {
    type Target = Page;

    fn deref(&self) -> &Page {
        &self.page
    }
}

impl std::ops::DerefMut for FilesChart {
    fn deref_mut(&mut self) -> &mut Page {
        &mut self.page
    }
}

/// A level at which a page's range of `seconds` takes more memory than one read may.
#[derive(Clone, Copy, Debug)]
struct TooFine {
    route: &'static str,
    seconds: u64,
    level: Level,
    /// The clock's second from which the level is tried again, since the collector's summaries can
    /// make a range smaller to read.
    retried_from: u64,
}

/// How long a range that took more memory than a read may stays at a coarser level.
const TOO_FINE_SECONDS: u64 = 600;

/// Data that can cross the worker boundary. Panel handles and window controls stay local.
pub(super) struct Page {
    recording: PathBuf,
    /// Only the previous page's empty buffers can go to the worker. The
    /// published points must stay readable until a completed request replaces them.
    spare: Option<Box<Points>>,
    reader: work::Cache,
    /// The page whose lines `points` holds and whose charts `panels` are.
    route: &'static str,
    /// What the page's board draws.
    graphs: Arc<Graphs>,
    /// Those of `graphs` that stand on the board, in view or not.
    placed: BTreeSet<String>,
    /// How far back the files keep readings, as their retention period read before `points`,
    /// none before the first read and where the recording had no directory.
    retention_seconds: Option<u64>,
    /// Oldest eligible stamp when this frame's reads began.
    kept_from: Option<u64>,
    /// What the charts read of the files at the level their range and plot give, and where that
    /// is the second level, the seconds `seconds` would hold too.
    /// A board's page shares them with those that follow it while its charts rest.
    points: Arc<Points>,
    /// Keep the channels seen in this range even when the pointer rests in a gap.
    fan_count: usize,
    /// The plot width the last read read for.
    read_pixels: u32,
    /// The range and the level of a read that took more memory than one may, so the reads after
    /// it start at the next level.
    too_fine: Option<TooFine>,
    /// The seconds for which a board's charts serve as they are, none where each read draws them.
    rest: Option<BoardRest>,
    /// The charts the last read covered, including those ready to scroll into view.
    /// None where it read every chart of the page.
    read_shown: Option<BTreeSet<String>>,
    /// Only the open Data table needs exact readings behind owner means and cut spans.
    inspected: Option<String>,
    /// The App the page chose that the last read read for, none where it chose none.
    read_app: Option<AppKey>,
    /// The executable whose group of the App's processes the page named that the last read read
    /// for, none where it named none.
    read_executable: Option<String>,
    /// The second the page chose that the last read read for, the hovered second or else the
    /// held one, none where it followed the newest.
    read_second: Option<u64>,
    /// The reading of the chosen second the hover or hold named that the last read read for, none
    /// where it named the second alone.
    read_name: Option<ReadingName>,
    /// Whether the files were read since macOS last hid the window, so the charts hold no
    /// second older than those the files held when it showed again: false before the first read
    /// and once macOS hides the window, and true from the start of the next read, whether it
    /// fails or not.
    read_since_hidden: bool,
    range_readout: bool,
    /// A change reported while opening that the next read must cover.
    opening_wake: bool,
    /// What came of the last read. One that failed left the charts read in part, so the page
    /// shows nothing of them, and its next tick after the failed read's rest reads again whether
    /// or not the files changed, while a frame waits for that tick rather than read again at
    /// every frame the error lasts.
    last_read: LastRead,
    /// When the tick took the newest reading the last read found, none where it found none.
    newest_wall_ns: Option<u64>,
    latest_name: Option<ReadingName>,
    latest_values: Vec<(Line, Option<f32>)>,
    /// Read exact seconds for the readouts and bars when a chart uses summaries
    /// or a second is chosen, without evicting the charts' cached files.
    seconds_reader: work::Cache,
    /// The chosen second, and on the CPU page the second before it, or where the charts read
    /// spans the seconds of their newest point. Unused where the charts read seconds
    /// and no second is chosen, since `points` then hold them.
    seconds: Points,
    /// Overview and each resource page share their App colors for this recording.
    app_colors: AppColors,
    /// Whom the board's graphs that ask for themselves draw apart.
    owners: BoardOwners,
    /// Ranks them, apart from the charts' own reader, which keeps finer spans.
    owners_reader: work::Cache,
    /// The wall seconds the charts of the last read show, empty before it.
    panels_seconds: std::ops::Range<u64>,
    /// The range the last read was asked for, which a measured switch waits for, none before it.
    #[cfg(feature = "automation")]
    laid: Option<Laid>,
    /// What the readouts read of the second the page chose or else the newest second the last read
    /// drew, keyed as the summary of a second keys them, none before the first read of the page and
    /// on the Apps page, which shows no reading of the whole Mac.
    summary: Option<Value>,
    /// The Apps the Top apps cards rank at the newest second the readouts read, none before the
    /// first read of the page and on a page that draws no such card.
    rankings: Option<SecondApps>,
    /// The Apps a board lists.
    board: BoardTables,
    /// What the page splits further than into Apps, none on a page that splits nothing.
    programs_asked: Option<ProgramsAsked>,
    /// What the board's table lists.
    table_listed: TableListed,
    /// Which temperature sensors the board lists.
    sensors_listed: SensorsListed,
    /// What the board's keys read as now where its charts draw means of many seconds, none where
    /// a point is one second.
    board_newest: BoardNewest,
    /// The Apps page's list of the Apps of the newest second the readouts read, in the shape the
    /// page lists, none before the first read of the page and on another page.
    app_list: Option<AppList>,
    /// The Apps page's process group table of the App the page drew, at the newest second the
    /// readouts read, in the table's order: none before the first read of the page, on another
    /// page, and where the page drew no App.
    executables: Vec<Executable>,
    /// The App the Apps page's totals charts drew in the last read, which the page keeps as its
    /// choice where it chose none: none before the first read of the page and on another page.
    app: Option<AppKey>,
    /// The CPU page's heatmap and bars, which read nothing on another page.
    cores: FilesCores,
    /// The watch on the files while the page draws the charts from them, none otherwise, and none
    /// before the recording process has made them.
    watch: Option<FilesWatch>,
    /// The second the last read made the charts' newest, until a frame draws it.
    drawn: Option<Drawn>,
    error: Option<FilesError>,
}

/// The wall clock a window the files draw reads the newest second from.
pub(crate) type Clock = Box<dyn Fn() -> SystemTime>;

/// What the window the files draw keeps whichever recording it shows, which an open of another
/// recording keeps too.
struct FilesWindow {
    reach_limit: u64,
    serial: Arc<std::sync::Mutex<()>>,
    /// The recording the window opened over, the live Mac's, which it draws again once it shows
    /// no recording the user opened: none where it opened over a saved recording alone.
    live: Option<PathBuf>,
    /// The clock whose second the range of each read ends at while the page follows the Mac.
    clock: Clock,
    /// What wakes the page when the files change, none before the app gives it.
    signal: Option<Signal>,
    /// The width of the widest plot the page drew, in the display's pixels, which the charts read
    /// the widest span no wider than one pixel's time of, or in points for a board's. The
    /// Overview's at the default window before a frame measured one.
    plot_pixels: u32,
    /// The charts in view the last time a frame drew any.
    shown: Option<DrawnCharts>,
    /// Keep Overview's chart IDs while away so returning from Apps need not read a day
    /// of offscreen histories. The next frame checks the actual charts and plot width.
    last_overview: Option<DrawnCharts>,
    timings: FilesTimings,
}

impl FilesWindow {
    fn drew(&mut self, route: &'static str, ids: BTreeSet<String>) {
        if route == "overview" {
            self.last_overview = None;
        } else if self
            .shown
            .as_ref()
            .is_some_and(|last| last.route == "overview")
        {
            self.last_overview = self.shown.take();
        }
        self.shown = Some(DrawnCharts { route, ids });
    }

    /// The charts the window has seen on this page, if it has drawn any.
    fn charts_for(&self, route: &str) -> Option<&DrawnCharts> {
        self.shown
            .iter()
            .chain(&self.last_overview)
            .find(|drawn| drawn.route == route)
    }

    fn drawn_of(&self, route: &str) -> Option<&BTreeSet<String>> {
        self.charts_for(route).map(|drawn| &drawn.ids)
    }
}

/// The charts a frame drew of one page, by their ids. Pages that draw the same chart give it the
/// same id, as the Overview and the GPU page do GPU activity, so the ids alone name no page.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DrawnCharts {
    route: &'static str,
    ids: BTreeSet<String>,
}

/// Why the charts the files drew may not be current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesError {
    Read(ReadError),
    /// The watch on the files could not begin, or stopped.
    Watch(io::ErrorKind),
    /// The clock, or the drawing of the charts, failed.
    Chart(String),
    /// What the page chose, its App's key or its executable filter, failed its checks.
    Request(String),
}

/// The notice of a folder the user opened that holds no recording the files can draw.
fn files_open_refusal(error: ReadError) -> String {
    match error {
        ReadError::Unreadable(io::ErrorKind::NotFound) => {
            "Recording unchanged: the folder holds no recording".to_owned()
        }
        ReadError::Refused | ReadError::Unreadable(_) => {
            format!("Recording unchanged: {}", FilesError::Read(error))
        }
    }
}

impl fmt::Display for FilesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(ReadError::Refused) => {
                formatter.write_str("The recording's files hold bytes that fail their checks")
            }
            Self::Read(ReadError::Unreadable(io::ErrorKind::OutOfMemory)) => {
                formatter.write_str("The chart needs more memory. Try a shorter range.")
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
            Self::Chart(message) | Self::Request(message) => formatter.write_str(message),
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

impl Page {
    /// Keep the hour's room down to the default Overview, but release it
    /// when zooming in further.
    fn keeps_range(route: &str, seconds: &std::ops::Range<u64>) -> bool {
        route == "overview"
            && (crate::time_range::HISTORY_SECONDS..=crate::time_range::LOADED_SECONDS)
                .contains(&(seconds.end - seconds.start))
    }

    fn shares_table(&self, seconds: &std::ops::Range<u64>) -> bool {
        self.panels_seconds.end - self.panels_seconds.start == seconds.end - seconds.start
            || (Self::keeps_range(self.route, &self.panels_seconds)
                && Self::keeps_range(self.route, seconds))
    }

    fn shares_points(&self, other: &Self) -> bool {
        self.route == other.route
            && self.points.level() == Level::Second
            && other.points.level() == Level::Second
            && self.points.reads_as(&other.points)
            && self.shares_table(&other.panels_seconds)
    }

    fn take_spare(&mut self, level: Level, seconds: &std::ops::Range<u64>) -> Option<Box<Points>> {
        self.spare
            .take()
            .filter(|_| level == Level::Second && self.shares_table(seconds))
    }

    fn prepare_points(&mut self, level: Level, seconds: &std::ops::Range<u64>, wanted: Points) {
        if let Some(spare) = self.take_spare(level, seconds) {
            self.points = Arc::new(*spare);
        }
        match Arc::get_mut(&mut self.points) {
            Some(points) => points_holding(points, wanted),
            // The page shown still draws these.
            None => self.points = Arc::new(wanted),
        }
    }

    fn new(recording: PathBuf) -> Self {
        Self {
            recording,
            spare: None,
            reader: work::Cache::default(),
            route: "overview",
            graphs: Arc::clone(&shipped().graphs),
            placed: shipped().placed(),
            retention_seconds: None,
            kept_from: None,
            points: Arc::new(Points::new(&page_lines(
                ("overview", &shipped().graphs),
                Shown::Every,
            ))),
            fan_count: 0,
            read_pixels: OVERVIEW_PLOT_PIXELS,
            too_fine: None,
            rest: None,
            read_shown: None,
            inspected: None,
            read_app: None,
            read_executable: None,
            read_second: None,
            read_name: None,
            read_since_hidden: false,
            range_readout: false,
            opening_wake: false,
            last_read: LastRead::Pending,
            newest_wall_ns: None,
            latest_name: None,
            latest_values: Vec::new(),
            app_colors: AppColors::default(),
            owners: BoardOwners::default(),
            owners_reader: work::Cache::default(),
            panels_seconds: 0..0,
            #[cfg(feature = "automation")]
            laid: None,
            seconds_reader: work::Cache::default(),
            seconds: Points::new(&readout_lines()),
            summary: None,
            rankings: None,
            board: BoardTables::default(),
            programs_asked: None,
            table_listed: TableListed::default(),
            sensors_listed: SensorsListed::None,
            board_newest: None,
            app_list: None,
            executables: Vec::new(),
            app: None,
            cores: FilesCores::new(),
            watch: None,
            drawn: None,
            error: None,
        }
    }
}

impl FilesChart {
    fn new(recording: PathBuf) -> Self {
        Self::with_page(Page::new(recording))
    }

    fn with_page(page: Page) -> Self {
        Self {
            window: FilesWindow {
                reach_limit: history_limit(HISTORY_DAYS),
                serial: Arc::default(),
                live: Some(page.recording.clone()),
                clock: Box::new(SystemTime::now),
                signal: None,
                plot_pixels: OVERVIEW_PLOT_PIXELS,
                shown: None,
                last_overview: None,
                timings: FilesTimings::new(),
            },
            panels: Vec::new(),
            work: work::Queue::default(),
            controls: None,
            pending: None,
            page,
        }
    }

    /// Where the readings of the files come from: the live Mac's recording the window opened over,
    /// or a recording the user opened in its place.
    fn source(&self) -> SourceMode {
        if self.window.live.as_ref() == Some(&self.recording) {
            SourceMode::Live
        } else {
            SourceMode::Recorded
        }
    }

    fn prepare_open(&mut self, recording: PathBuf) -> Self {
        // Release cached rows before another recording can reserve its decoders.
        // On refusal the old points remain usable and its next read refills the caches.
        if self.work.pending() {
            self.work = work::Queue::default();
            self.opening_wake = true;
        }
        self.reader.discard_open_parts();
        self.seconds_reader.discard_open_parts();
        self.owners_reader.discard_open_parts();
        self.cores.reader.discard_open_parts();
        let mut next = Self::new(recording);
        next.window.reach_limit = self.window.reach_limit;
        next.window.plot_pixels = self.window.plot_pixels;
        next.window.signal.clone_from(&self.window.signal);
        let now = (self.window.clock)();
        next.window.clock = Box::new(move || now);
        next
    }

    /// Reads the files of `recording` in place of those it read, keeping nothing read of them and
    /// all the window keeps.
    fn reopen(&mut self, recording: PathBuf) {
        let mut reopened = Self::new(recording);
        std::mem::swap(&mut reopened.window, &mut self.window);

        *self = reopened;
    }

    /// What a window the user closes keeps for the window opened again, which draws the charts
    /// from it at once and reads in its first frame only what a window macOS shows again reads,
    /// since the readers keep the files they decoded. It keeps neither what wakes the closed page
    /// nor the watch that wakes it, and the window opened again gives the page its own.
    fn closed(mut self) -> Self {
        self.work = work::Queue::default();
        self.pending = None;
        self.window.signal = None;
        self.watch = None;
        self.read_since_hidden = false;
        self
    }

    /// Takes what wakes the page when the files change.
    fn wake_with(&mut self, signal: Signal) {
        self.window.signal = Some(signal);
    }

    /// Lets go of the watch on the files, so their appends wake nothing, since a page that draws
    /// no charts from them keeps no watch on them.
    fn watch_let_go(&mut self) {
        self.watch = None;
    }

    /// Polling can discover a replacement through either the chart range or
    /// the held tick, which can lie outside the chart. Appends leave both
    /// file revisions alone while the same part grows.
    fn coverage_inputs(&self) -> (Option<u64>, u64, u64) {
        (
            self.kept_from,
            self.reader.files_revision(),
            self.seconds_reader.files_revision(),
        )
    }

    /// Keeps a watch on the files where the app gave the page a wake: begins one where none
    /// runs, and lets go of one that stopped, saying why, so the next tick begins another.
    fn watch_keep(&mut self) -> Result<(), FilesError> {
        let Some(signal) = &self.window.signal else {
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

    /// Reads the seconds of the files the charts of page `route` show, `laid` as the page lays
    /// them, up to `now`, and draws the page's charts of them, reading only the lines that page
    /// draws, with its readouts, heatmap and bars, of what the page `chosen`. Whether the charts
    /// changed.
    fn read(
        &mut self,
        route: &'static str,
        laid: Laid,
        now: SystemTime,
        chosen: &Chosen<'_>,
    ) -> Result<bool, FilesError> {
        self.last_read = LastRead::Failed;
        self.read_for(route, chosen)?;
        let groups = chosen_groups(chosen.executable).map_err(FilesError::Request)?;
        let newest_wall_ns_before = self.newest_wall_ns;
        let now_second = since_epoch(now)?.as_secs();
        let app_list::AppChoice {
            key: groups_of,
            ranked,
        } = if route == APP_LIST_ROUTE {
            self.read_groups_app(now_second)?
        } else {
            app_list::AppChoice::default()
        };
        let groups_read = GroupsRead {
            app: groups_of.as_ref(),
            chosen: &groups,
        };
        let (mut seconds, board) = self.read_range_led(laid, now_second, &groups_read)?;
        self.fan_count = crate::live_projection::files_projection::files_fan_count(&self.points);

        let cores_changed =
            route == "cpu" && self.cores_draw(laid, &seconds, now_second, &groups_read)?;
        let (summary, rankings) = self.read_summary(route)?;
        let listed = (route == APP_LIST_ROUTE).then(|| self.app_list_read(ranked));
        let app_list = listed.transpose()?;
        // Where the newest seconds listed no App, as once the collector stopped, the page draws the
        // first App the charts' newest second lists, whose process groups they read again.
        let app = groups_of
            .clone()
            .or_else(|| app_list.as_ref()?.first.clone());
        if app != groups_of {
            let first_app = GroupsRead {
                app: app.as_ref(),
                ..groups_read
            };
            seconds = self.read_range(laid, now_second, &first_app)?;
        }
        let executables = self.read_executables(route)?;
        let apps = match board {
            Some(board) => board,
            None => self.read_apps(route, app.as_ref(), &groups, &seconds)?,
        };
        let panels_changed = self.draw_panels(route, &apps.drawn, laid, seconds)?;
        let changed = panels_changed
            || self.board != apps.tables
            || self.summary != summary
            || self.rankings != rankings
            || self.app_list != app_list
            || self.executables != executables
            || cores_changed;
        self.summary = summary;
        self.rankings = rankings;
        self.board = apps.tables;
        self.app_list = app_list;
        self.executables = executables;
        self.app = app.map(|(kind, key)| page_app_key(kind, &key));
        self.board_read_ends(laid, now_second)?;
        self.drawn_time(newest_wall_ns_before);
        self.last_read = LastRead::Succeeded;
        Ok(changed)
    }

    /// The process groups the second shown lists, none on a page without a table of one App's.
    fn read_executables(&self, route: &'static str) -> Result<Vec<Executable>, FilesError> {
        if route == APP_LIST_ROUTE {
            second_executables(self.seconds_points(), self.shown())
        } else {
            Ok(Vec::new())
        }
    }

    /// Draws the charts of page `route` of the points read, over wall seconds `seconds`, with the
    /// charts by owner `apps`. Whether they changed. Charts that did not change stay the charts
    /// the page holds, since a plot draws again for a chart that is not the one it drew.
    fn draw_panels(
        &mut self,
        route: &'static str,
        apps: &[OwnersDrawn],
        laid: Laid,
        seconds: std::ops::Range<u64>,
    ) -> Result<bool, FilesError> {
        let edges = self.draw_panels_edges(laid, &seconds)?;
        let mut panels = page_panels(
            (route, &self.graphs),
            &self.points,
            apps,
            seconds.clone(),
            self.read_charts(),
            self.read_name.map(|_| self.seconds_points()),
            self.inspected.as_deref().map(|id| (id, edges.as_slice())),
        )
        .map_err(FilesError::Chart)?;
        // Owner peaks need individual readings. A long overview stays
        // summarized until the reader narrows it to the inspection window.
        if seconds.end - seconds.start <= crate::time_range::LOADED_SECONDS
            && let Some(id) = self.page.inspected.as_deref()
            && let Some(chart) = apps.iter().find(|chart| chart.id() == id)
            && let Some(panel) = panels.iter_mut().find(|panel| panel.id == id)
        {
            let page = &mut self.page;
            let mut lookup = chart.peak_request(&page.points);
            if let Some(exact) = &mut lookup {
                page.seconds_reader
                    .get()
                    .read_at(&page.recording, seconds.clone(), Level::Second, exact)
                    .map_err(FilesError::Read)?;
            }

            chart
                .put_peaks(Rc::make_mut(panel), &page.points, lookup.as_ref(), &seconds)
                .map_err(FilesError::Read)?;
        }
        if self.read_name.is_some()
            && let Some(name) = self.shown()
        {
            let exact = if self.points.level() == Level::Second {
                &self.points
            } else {
                self.seconds_points()
            };
            for chart in apps {
                if let Some(panel) = panels.iter_mut().find(|panel| panel.id == chart.id())
                    && panel.lines.iter().any(|line| line.owner.is_some())
                {
                    chart
                        .put_selected(Rc::make_mut(panel), exact, &name)
                        .map_err(FilesError::Read)?;
                }
            }
        }

        let changed = self.panels != panels;
        if changed {
            self.panels = panels;
        }
        self.panels_seconds = seconds;
        Ok(changed)
    }

    fn draw_panels_edges(
        &mut self,
        laid: Laid,
        seconds: &std::ops::Range<u64>,
    ) -> Result<Vec<Points>, FilesError> {
        let Some(id) = self.inspected.as_ref() else {
            return Ok(Vec::new());
        };
        if self.points.level() == Level::Second {
            return Ok(Vec::new());
        }

        // A short chart can draw through the end of the newest tick's span.
        // The table can hold only the seconds in the actual view.
        let view = match (laid, self.newest_wall_ns) {
            (Laid::Newest(range), Some(wall)) => {
                self.range_seconds(range, wall / NANOSECONDS_PER_SECOND)
            }
            _ => seconds.clone(),
        };
        let whole = files_whole_spans(&self.points, &view);
        let leading = view.start..whole.start.min(view.end);
        let trailing = whole.end..view.end;
        let lines = page_lines(self.page_of(), Shown::Drawn(&BTreeSet::from([id.clone()])));
        let mut edges = Vec::new();
        let page = &mut self.page;
        for edge in [leading, trailing] {
            if edge.is_empty() || lines.is_empty() {
                continue;
            }
            let mut exact = Points::new(&lines);
            page.seconds_reader
                .get()
                .read_seconds(&page.recording, edge, &mut exact)
                .map_err(FilesError::Read)?;
            edges.push(exact);
        }

        Ok(edges)
    }

    /// Keep the requested charts, selection and plot width even if reading retention fails,
    /// so the frame that shows the failure waits for the next tick.
    fn read_for(&mut self, route: &'static str, chosen: &Chosen<'_>) -> Result<(), FilesError> {
        self.read_route(route);
        self.read_shown = self.window.drawn_of(route).cloned();
        self.read_pixels = self.window.plot_pixels;
        self.read_app = chosen.app.cloned();
        self.read_executable = chosen.executable.map(str::to_owned);
        self.read_second = chosen.second;
        self.read_name = chosen.name;
        self.read_since_hidden = true;
        self.opening_wake = false;
        (self.retention_seconds, self.kept_from) = retained_window(&self.recording)
            .map_err(FilesError::Read)?
            .unzip();

        Ok(())
    }

    /// Times the charts' newest second where the read made it newer than the second at wall
    /// nanosecond `newest_wall_ns_before`, the newest before it.
    fn drawn_time(&mut self, newest_wall_ns_before: Option<u64>) {
        // A second is timed once, when it first becomes the charts' newest, since a later
        // change to the files was another second's.
        if let Some(wall_ns) = self.newest_wall_ns
            && newest_wall_ns_before
                .is_none_or(|newest_wall_ns_before| newest_wall_ns_before < wall_ns)
        {
            self.drawn = Some(Drawn {
                wall_ns,
                changed_ns: self.watch.as_ref().and_then(FilesWatch::changed_ns),
            });
        }
    }

    /// Reads the files of the charts' seconds, `laid` as the page lays them, up to `now_second`,
    /// and the process groups `groups` reads, and gives the charts' wall seconds: those the hold
    /// keeps, or the range's, which end at the newest second the files hold.
    fn read_range(
        &mut self,
        laid: Laid,
        now_second: u64,
        groups: &GroupsRead<'_>,
    ) -> Result<std::ops::Range<u64>, FilesError> {
        let range = match laid {
            Laid::Held(TimeWindow { first, span }) => {
                // A window can open on a long list of executables with every plot below
                // the fold. Publish the exact second first. Layout then requests just
                // the histories in view. The offline reader has no wake or layout pass.
                if self.route == APP_LIST_ROUTE
                    && self.window.signal.is_some()
                    && self.read_shown.is_none()
                    && self.range_level(span, now_second) != Level::Second
                {
                    self.read_shown = Some(BTreeSet::new());
                }
                let seconds = first..first + span;
                self.read_files(&seconds, now_second, groups)?;
                return Ok(seconds);
            }
            Laid::Newest(range) => range,
        };
        let clock = self.range_seconds(range, now_second);
        // The first read, or one after the charts showed seconds of the range that ends at the
        // clock, finds the newest reading there. Where they showed older seconds, as in a
        // recording opened long after it stopped, a read of that range would find nothing and
        // leave the charts' files to be read again, so the read finds the newest reading first.
        if self.panels_seconds.is_empty() || clock.start < self.panels_seconds.end {
            let first_read = self.read_files(&clock, now_second, groups)?;
            if let Some(last) = self.range_last(&clock) {
                let drawn = self.range_seconds(range, last);
                // The newest reading trails the clock by more than a tick takes to land, so the
                // range that ends at it begins before the read did.
                if drawn.start < first_read {
                    self.read_files(&drawn, now_second, groups)?;
                }
                return Ok(drawn);
            }
        }

        let newest = self
            .page
            .seconds_reader
            .get()
            .newest_second(&self.page.recording, now_second + 1)
            .map_err(FilesError::Read)?;
        let drawn = match newest {
            Some(newest) => self.range_seconds(range, newest),
            None => clock,
        };
        self.read_files(&drawn, now_second, groups)?;
        Ok(drawn)
    }

    /// Forgets what the last read drew where it drew a page other than `route`.
    fn read_route(&mut self, route: &'static str) {
        if self.route != route {
            self.route = route;
            self.panels = Vec::new();
            self.summary = None;
            self.rankings = None;
            self.board = BoardTables::default();
            self.board_newest = None;
            self.app_list = None;
            self.executables = Vec::new();
            self.app = None;
            self.page.cores = FilesCores::new();
        }
    }

    /// The charts by owner of page `route` of the owners the read took, ranked over wall seconds
    /// `shown`, the range the charts show: on the Apps page those of the totals of the App whose
    /// key is `app`, the App the page chose, and those of its `groups`. `read_board` reads a
    /// board's.
    fn read_apps(
        &mut self,
        route: &str,
        app: Option<&(KeyKind, Vec<u8>)>,
        groups: &ChosenGroups,
        shown: &std::ops::Range<u64>,
    ) -> Result<AppsRead, FilesError> {
        let drawn = if route == APP_LIST_ROUTE {
            let groups = page_app_groups(&self.points, groups, shown);
            page_app_totals(&self.points, app).and_then(|mut drawn| {
                drawn.extend(groups?);
                Ok(drawn)
            })
        } else {
            let page = &mut self.page;
            let visible = page.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn);
            page_apps(route, &page.points, shown, visible, &mut page.app_colors)
        };
        Ok(AppsRead {
            drawn: drawn.map_err(FilesError::Read)?,
            ..AppsRead::default()
        })
    }

    /// Reads the charts' range as `read_range` does, and on a board the Apps it ranks, with the
    /// programs of the App that led when it was last read. Only the ranking tells which App leads
    /// now, so where another took the lead it reads the range once more, with that App's programs.
    fn read_range_led(
        &mut self,
        laid: Laid,
        now_second: u64,
        groups: &GroupsRead<'_>,
    ) -> Result<(std::ops::Range<u64>, Option<AppsRead>), FilesError> {
        if self.route != EVERYTHING_ROUTE {
            // Nothing of another page waits, and a page that waits is read again at once.
            self.owners.awaited = false;
            return Ok((self.read_range(laid, now_second, groups)?, None));
        }

        let led = self.programs_app();
        let mut groups = GroupsRead {
            app: led.as_ref(),
            ..*groups
        };
        self.board_owners_begin(laid, now_second);
        let mut seconds = self.read_range(laid, now_second, &groups)?;
        if self.board_owners_follow(&seconds)? {
            seconds = self.read_range(laid, now_second, &groups)?;
        }
        let mut read = self.read_board(&seconds).map_err(FilesError::Read)?;
        let leader = read
            .leader
            .take()
            .filter(|leader| groups.app != Some(leader));
        if leader.is_some() {
            groups.app = leader.as_ref();
            seconds = self.read_range(laid, now_second, &groups)?;
            read = self.read_board(&seconds).map_err(FilesError::Read)?;
        }
        Ok((seconds, Some(read)))
    }

    fn read_board(&mut self, shown: &std::ops::Range<u64>) -> Result<AppsRead, ReadError> {
        let page = &mut self.page;
        let visible = page.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn);
        let ranks = board_ranked(&page.points, shown)?;
        let leaders = BoardLeaders {
            ranks: ranks.as_ref(),
            asked: &page.owners.asked,
        };
        let drawn = page
            .app_colors
            .board_apps(&page.graphs, &page.points, leaders, visible)?;
        let programs = match &ranks {
            Some(ranks) => page.programs_over(ranks, shown)?,
            None => None,
        };
        let range = ranks.map(|ranks| {
            let read = (&*page.points, shown);
            page.app_colors
                .board_table(&ranks, read, &page.table_listed)
        });
        Ok(AppsRead {
            drawn,
            leader: programs.as_ref().and_then(|programs| programs.app.clone()),
            tables: BoardTables {
                range: range.transpose()?,
                second: page.read_board_second()?,
                programs: BoardPrograms {
                    range: programs,
                    second: page.programs_second()?,
                },
            },
        })
    }

    fn range_points(&self, level: Level, groups: &GroupsRead<'_>) -> Points {
        let charts = self.charts_for_range(level);
        let lines = self.range_lines(level, charts);
        let mut group_measures = page_group_measures(self.read_charts(), groups.chosen);
        app_measures_join(&mut group_measures, &self.programs_measures());
        if level == Level::Second {
            app_measures_join(&mut group_measures, &readout_group_measures(self.route));
        }
        // The Apps page's totals charts draw the chosen App alone, and its list, which ranks every
        // App, reads apart from them, so the read takes no other App over the range.
        let (app_measures, app_alone) = if self.route == APP_LIST_ROUTE {
            match groups.app {
                Some(app) if level == Level::Second && self.read_executable.is_none() => {
                    (readout_app_measures(self.page_of()), Some(app))
                }
                Some(app) => (
                    page_app_measures(self.page_of(), self.read_charts()),
                    Some(app),
                ),
                None => (Vec::new(), None),
            }
        } else {
            let mut app_measures = page_app_measures(self.page_of(), charts);
            if level == Level::Second {
                app_measures_join(&mut app_measures, &readout_app_measures(self.page_of()));
            }
            (app_measures, None)
        };
        let asked = PointsAsked {
            lines: &lines,
            states: STATES_ROUTES.contains(&self.route) && level == Level::Second,
            temperatures: self.temperatures_asked() && level == Level::Second,
            app_measures: &app_measures,
            app_alone,
            groups: groups_asked(groups.app, &group_measures),
            questions: self.board_questions(level),
        };
        points_of(asked)
    }

    /// Reads the files of the charts' range `seconds` up to `now_second` at the level the range
    /// and the plot give, and the seconds the readouts, the heatmap and the bars read: in the
    /// charts' read where it reads seconds, so the page opens each file once, and apart where it
    /// reads spans. Where the seconds hold more readings than a chart paints, the charts read the
    /// spans of ten seconds. The first second read of the charts' range.
    fn read_files(
        &mut self,
        seconds: &std::ops::Range<u64>,
        now_second: u64,
        groups: &GroupsRead<'_>,
    ) -> Result<u64, FilesError> {
        let chart = self.seconds_read(seconds);
        let chosen = self
            .read_second
            .map(|second| self.read_chosen_second_seconds(second));
        if let Some(watch) = &mut self.page.watch {
            watch.follow_days(&self.page.recording, chart, chosen);
        }
        let (mut level, mut first) = self.read_files_fitting(seconds, now_second, groups)?;
        // Each reading of a second is a point, and runs whose clocks overlap, as after the Mac's
        // clock was set back, read a second more than once, so an hour of seconds can hold more
        // points than a chart paints. A span merges every run that read it, so the spans of ten
        // seconds fit whenever the requested seconds themselves would have fit.
        if level == Level::Second && self.page.points.count() > crate::data::LIVE_SAMPLE_LIMIT {
            level = Level::TenSeconds;
            // The extra ranked charts were for the read of individual seconds alone.
            self.read_shown = self.window.drawn_of(self.route).cloned();
            first = self.read_files_at(level, seconds, groups)?;
        }
        // A point of a span names no reading within it, so where the charts read spans, the newest
        // reading is read from the seconds of their newest point, under a hover or a hold too.
        self.newest_wall_ns = if level == Level::Second {
            newest_reading_wall_ns(&self.page.points)
        } else {
            self.read_newest_seconds(now_second, groups.app)?
        };
        self.keep_latest();
        if let Some(chosen) = self.read_second {
            self.read_chosen_second(chosen, groups.app)?;
        }
        Ok(first)
    }

    /// The level the page's range of `seconds` reads at the width drawn, past one that took more
    /// memory than a read may.
    fn range_level(&self, seconds: u64, now_second: u64) -> Level {
        let level = if self.route == EVERYTHING_ROUTE {
            board_level(seconds, self.read_pixels)
        } else {
            chart_level(seconds, self.read_pixels)
        };
        let too_fine = self.too_fine.filter(|read| {
            read.route == self.route && read.seconds <= seconds && now_second < read.retried_from
        });
        let fits = too_fine.and_then(|read| coarser(read.level));
        fits.map_or(level, |fits| fits.max(level))
    }

    /// Reads the charts' range `seconds` at the finest level that is worth reading and fits the
    /// memory one read may take, since a chart of wider spans answers more than a refusal does.
    /// The level read and the first second read.
    fn read_files_fitting(
        &mut self,
        seconds: &std::ops::Range<u64>,
        now_second: u64,
        groups: &GroupsRead<'_>,
    ) -> Result<(Level, u64), FilesError> {
        let length = seconds.end - seconds.start;
        let mut level = self.range_level(length, now_second);
        for _ in Level::ALL {
            let refused = match self.read_files_at(level, seconds, groups) {
                Ok(first) => return Ok((level, first)),
                Err(error) => error,
            };
            let too_large = FilesError::Read(ReadError::Unreadable(io::ErrorKind::OutOfMemory));
            let Some(next) = coarser(level).filter(|_| refused == too_large) else {
                return Err(refused);
            };
            self.page.too_fine = Some(TooFine {
                route: self.route,
                seconds: length,
                level,
                retried_from: now_second + TOO_FINE_SECONDS,
            });
            level = next;
        }
        unreachable!("no level is coarser than the last");
    }

    /// Keep the newest tick before a hold reuses the seconds buffer.
    fn keep_latest(&mut self) {
        let page = &mut self.page;
        page.latest_values.clear();
        let spans = page.points.level() != Level::Second;
        let points = if spans { &page.seconds } else { &page.points };
        page.latest_name = shown_name(points, None, None);
        if spans && let Some(last) = points.count().checked_sub(1) {
            for &line in page.points.lines() {
                let value = points.value(last, line).and_then(|value| value.to_f32());
                page.latest_values.push((line, value));
            }
        }
    }

    /// Reads the files of the charts' range `seconds` at `level`, with the seconds the readouts
    /// read where the level reads seconds. The read takes in the second before the range too,
    /// where the range that ends at the newest reading begins while it trails the clock. It takes
    /// the process groups `groups` reads too, and those the readouts read. The first second read
    /// of the charts' range.
    fn read_files_at(
        &mut self,
        level: Level,
        seconds: &std::ops::Range<u64>,
        groups: &GroupsRead<'_>,
    ) -> Result<u64, FilesError> {
        // A scroll paints before the page learns which charts came into view. Keep the
        // ranked charts together so that first frame has their lines, including both
        // directions of disk traffic where the table reads only their sum.
        if level == Level::Second
            && groups.app.is_some()
            && let Some(charts) = &mut self.read_shown
        {
            groups.chosen.include_ranked_charts(charts);
        }

        let wanted = self.range_points(level, groups);
        self.page.reader.select_range(self.route, level);
        self.page.prepare_points(level, seconds, wanted);
        let first = seconds.start.saturating_sub(NEWEST_TRAIL_SECONDS);
        let read = if level == Level::Second {
            self.seconds_read(seconds)
        } else {
            first..seconds.end
        };

        let page = &mut self.page;
        let reader = page.reader.get();
        let recording = &page.recording;
        let Some(points) = Arc::get_mut(&mut page.points) else {
            unreachable!("only this page holds the points it prepared");
        };
        let result = if level == Level::Second && Page::keeps_range(page.route, seconds) {
            reader.read_recent(recording, read, points)
        } else if page.route == APP_LIST_ROUTE && page.read_executable.is_some() {
            reader.read_at_tracking(recording, read, level, points, seconds.clone())
        } else {
            reader.read_at(recording, read, level, points)
        };
        result.map_err(FilesError::Read)?;
        Ok(first)
    }

    /// The App whose totals and process groups the charts read. Only a page without a choice
    /// needs to list the Apps before reading the charts, to find the one of highest CPU.
    fn read_groups_app(&mut self, now_second: u64) -> Result<app_list::AppChoice, FilesError> {
        if let Some(app) = &self.read_app {
            return Ok(app_list::AppChoice {
                key: Some(files_app_key(app).map_err(FilesError::Request)?),
                ranked: None,
            });
        }

        let listed = match self.read_second {
            Some(chosen) => chosen..chosen + 1,
            None => now_second.saturating_sub(NEWEST_TRAIL_SECONDS)..now_second + 1,
        };
        self.read_app_seconds(listed)?;
        match shown_name(&self.page.seconds, self.read_second, self.read_name) {
            Some(reading) => app_list::AppChoice::first(&self.page.seconds, reading),
            None => Ok(app_list::AppChoice::default()),
        }
    }

    /// Lists the Apps at the exact reading the charts show, even if another tick has landed
    /// since the charts read. A chosen second and the newest second of a span already include
    /// every App. For charts of seconds, only the search for a first App read them all.
    fn app_list_read(&mut self, ranked: Option<app_list::AppRanks>) -> Result<AppList, FilesError> {
        let shown = self.shown();
        if let Some(reading) = shown
            && self.read_second.is_none()
            && self.page.points.level() == Level::Second
        {
            let listed = self.read_app.is_none()
                && (0..self.page.seconds.count())
                    .any(|index| self.page.seconds.place(index).name() == reading);
            if listed {
                return second_app_list(&self.page.seconds, shown, ranked);
            }

            self.read_app_seconds(reading.wall_second..reading.wall_second + 1)?;
        }
        second_app_list(&self.page.seconds, shown, None)
    }

    /// Reads every App for the list alone. The charts take only one App over their range.
    fn read_app_seconds(&mut self, listed: std::ops::Range<u64>) -> Result<(), FilesError> {
        let wanted = points_of(PointsAsked {
            lines: &[],
            states: false,
            temperatures: false,
            app_measures: &readout_app_measures((APP_LIST_ROUTE, &self.graphs)),
            app_alone: None,
            groups: None,
            questions: Vec::new(),
        });
        points_holding(&mut self.page.seconds, wanted);
        self.page
            .seconds_reader
            .get()
            .read_seconds(&self.page.recording, listed, &mut self.page.seconds)
            .map_err(FilesError::Read)
    }

    /// Reads the seconds of the charts' newest point up to `now_second`, where the charts read
    /// spans, as the readouts and the bars read them, and gives when the tick took
    /// the newest of their readings, none where they hold none. A point that spans ten minutes or
    /// an hour has its newest second in its newest minute unless the run stopped, so they read
    /// that minute, and the whole span only where the minute holds no reading. They read the
    /// process groups of App `groups_of` the readouts read.
    fn read_newest_seconds(
        &mut self,
        now_second: u64,
        groups_of: Option<&(KeyKind, Vec<u8>)>,
    ) -> Result<Option<u64>, FilesError> {
        let (Some(newest), Some(end)) = (
            self.page.points.count().checked_sub(1),
            newest_end(&self.page.points),
        ) else {
            // The charts drew no point, so the readouts read none.
            self.page.seconds = self.seconds_wanted(groups_of);
            return Ok(None);
        };

        let first = self.page.points.wall_second(newest);
        self.read_newest_within(first..end.min(now_second + 1), groups_of)
    }

    /// Reads the newest minute of `seconds` that way, and all of them where it holds no reading.
    fn read_newest_within(
        &mut self,
        seconds: std::ops::Range<u64>,
        groups_of: Option<&(KeyKind, Vec<u8>)>,
    ) -> Result<Option<u64>, FilesError> {
        let wanted = self.seconds_wanted(groups_of);
        points_holding(&mut self.page.seconds, wanted);
        let std::ops::Range {
            start: first,
            end: last,
        } = seconds;
        let newest_minute = ((last - 1) / 60 * 60).max(first);

        // Only bars following the newest tick need its predecessor here.
        let prior = u64::from(self.route == "cpu" && self.read_second.is_none());
        let read = newest_minute.saturating_sub(prior)..last;
        self.page
            .seconds_reader
            .get()
            .read_seconds(&self.page.recording, read, &mut self.page.seconds)
            .map_err(FilesError::Read)?;
        let minute_read = (self.page.seconds.count().checked_sub(1))
            .is_some_and(|newest| self.page.seconds.wall_second(newest) >= newest_minute);
        if !minute_read && newest_minute > first {
            let read = first.saturating_sub(prior)..last;
            self.page
                .seconds_reader
                .get()
                .read_at(
                    &self.page.recording,
                    read,
                    Level::Second,
                    &mut self.page.seconds,
                )
                .map_err(FilesError::Read)?;
        }
        Ok(newest_reading_wall_ns(&self.page.seconds))
    }

    /// Reads the chosen second `chosen` as the readouts and the bars read it, with the process
    /// groups of App `groups_of` the readouts read, from the files of the run that read the
    /// reading the page named, or of every run where it named none.
    fn read_chosen_second(
        &mut self,
        chosen: u64,
        groups_of: Option<&(KeyKind, Vec<u8>)>,
    ) -> Result<(), FilesError> {
        let wanted = self.seconds_wanted(groups_of);
        points_holding(&mut self.page.seconds, wanted);

        let seconds = self.read_chosen_second_seconds(chosen);
        let read = match self.read_name {
            Some(name) => self.page.seconds_reader.get().read_run_seconds(
                &self.page.recording,
                seconds,
                name.run,
                &mut self.page.seconds,
            ),
            None => self.page.seconds_reader.get().read_seconds(
                &self.page.recording,
                seconds,
                &mut self.page.seconds,
            ),
        };
        read.map_err(FilesError::Read)
    }

    /// The wall seconds a read of chosen second `chosen` takes, and on the CPU page the second
    /// before it too, since the busy share the bars show of a reading runs from the reading of
    /// the tick before it.
    fn read_chosen_second_seconds(&self, chosen: u64) -> std::ops::Range<u64> {
        if self.route == "cpu" {
            chosen.saturating_sub(1)..chosen + 1
        } else {
            chosen..chosen + 1
        }
    }

    /// Points that hold what the readouts and the bars read of the seconds, with the process
    /// groups of App `groups_of` the readouts read.
    fn seconds_wanted(&self, groups_of: Option<&(KeyKind, Vec<u8>)>) -> Points {
        let mut lines = self.seconds_lines_read();
        let mut app_measures = readout_app_measures(self.page_of());
        if self.points.level() != Level::Second {
            lines_join(&mut lines, self.points.lines().to_vec());
            app_measures_join(&mut app_measures, self.points.app_measures());
        }
        let mut group_measures = readout_group_measures(self.route);
        if self.read_name.is_some() && self.points.level() != Level::Second {
            // Group charts can separate disk reads from writes and show page-ins.
            app_measures_join(&mut group_measures, self.points.group_measures());
        }
        let level = self.points.level();
        points_of(PointsAsked {
            lines: &lines,
            states: STATES_ROUTES.contains(&self.route),
            temperatures: self.temperatures_asked(),
            app_measures: &app_measures,
            app_alone: None,
            groups: groups_asked(groups_of, &group_measures),
            questions: if level == Level::Second {
                Vec::new()
            } else {
                self.board_questions(level)
            },
        })
    }

    /// The lines the readouts, and on the CPU page the heatmap and bars, read, none on the Apps
    /// page, which shows no reading of the whole Mac, and none on the Computer page, which shows
    /// its facts alone.
    fn seconds_lines_read(&self) -> Vec<Line> {
        if [APP_LIST_ROUTE, COMPUTER_ROUTE].contains(&self.route) {
            return Vec::new();
        }
        let mut lines = readout_lines();
        if self.route == EVERYTHING_ROUTE {
            lines_join(&mut lines, self.graphs.fact_lines().collect());
        }
        if self.route == "gpu" {
            lines.extend(GPU_DRIVER_DETAILS.map(|(_, _, line)| line));
        }
        if self.route == "cpu" {
            lines_join(&mut lines, self.page.cores.lines());
        }
        lines
    }

    /// The first busy interval needs the tick before the heatmap starts,
    /// even when the newest tick trails the clock by a second.
    fn seconds_read(&self, seconds: &std::ops::Range<u64>) -> std::ops::Range<u64> {
        let first = if self.route == "cpu" {
            seconds
                .start
                .min(heatmap_window(seconds).start)
                .saturating_sub(1)
        } else {
            seconds.start
        };
        first.saturating_sub(NEWEST_TRAIL_SECONDS)..seconds.end
    }
}

impl Page {
    fn page_of(&self) -> PageOf<'_> {
        (self.route, &self.graphs)
    }

    /// Whether a watch follows the files, so its wake reads them as they change.
    fn watch_follows(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.failure().is_none())
    }

    /// The seconds the readouts and the bars read: those read apart from the charts where a
    /// second is chosen, and otherwise the charts' points where those are seconds and the
    /// seconds read apart from them where they are spans.
    fn seconds_points(&self) -> &Points {
        if self.range_readout {
            return &self.points;
        }
        seconds_of(&self.points, &self.seconds, self.read_second)
    }

    /// Whether the page shows what each temperature sensor read.
    fn temperatures_asked(&self) -> bool {
        self.route == "energy"
            || (self.route == EVERYTHING_ROUTE && self.sensors_listed == SensorsListed::Every)
    }

    fn temperatures(&self) -> Option<&Temperatures> {
        if !self.temperatures_asked() || self.last_read != LastRead::Succeeded {
            return None;
        }

        let seconds = self.seconds_points();
        let shown = shown_of(seconds, self.read_second, self.read_name)?;
        seconds.temperatures(shown)
    }

    fn repeated_second(&self, second: u64) -> bool {
        let Some(last) = shown_of(&self.points, Some(second), None) else {
            return false;
        };
        last > 0 && self.points.wall_second(last - 1) == second
    }

    /// Second-resolution plots already carry the readouts for every tick.
    /// Resolve a preview against those same rows, including a real gap.
    fn select_in_range(&mut self, route: &str, chosen: &Chosen<'_>, preview: bool) -> bool {
        if self.route != route
            || route == COMPUTER_ROUTE
            || !self.read_since_hidden
            || self.opening_wake
            || self.last_read != LastRead::Succeeded
            || self.points.level() != Level::Second
            // An owner point can pool several ticks. The worker must separate them.
            || chosen.name.is_some_and(|name| self.repeated_second(name.wall_second))
            || self.read_app.as_ref() != chosen.app
            || self.read_executable.as_deref() != chosen.executable
            || (self.read_second, self.read_name) == (chosen.second, chosen.name)
            || chosen
                .second
                .is_some_and(|second| !self.panels_seconds.contains(&second))
        {
            return false;
        }
        let name = shown_name(&self.points, chosen.second, chosen.name);
        if route == APP_LIST_ROUTE {
            // The plotted App and its groups cover the closed picker. A named
            // group needs incident coverage, and the picker needs every App.
            if chosen.second.is_none() || (name.is_some() && (!preview || chosen.app.is_none())) {
                return false;
            }
            let Ok(list) = second_app_list(&self.points, name, None) else {
                return false;
            };
            let Ok(groups) = second_executables(&self.points, name) else {
                return false;
            };
            self.read_second = chosen.second;
            self.read_name = chosen.name;
            self.range_readout = true;
            self.app_list = Some(list);
            self.executables = groups;
            return true;
        }
        if name.is_some_and(|reading| !self.points.facts_apply_to(&reading)) {
            return false;
        }
        let Ok(rankings) = page_rankings(route, &self.points, name) else {
            return false;
        };
        if route == "cpu" {
            let shown = shown_of(&self.points, chosen.second, chosen.name);
            let heatmap = self.cores.heatmap.take();
            let result = self.cores.draw(CoreRead::Shown(None), &self.points, shown);
            self.cores.heatmap = heatmap;
            if !matches!(result, Ok(CoresDrawn::Drawn(_))) {
                return false;
            }
        }
        self.read_second = chosen.second;
        self.read_name = chosen.name;
        self.range_readout = true;
        self.summary = Some(self.readouts(rankings.as_ref()));
        self.rankings = rankings;
        if route == EVERYTHING_ROUTE {
            let Ok(table) = self.read_board_second() else {
                return false;
            };
            self.board.second = table;
        }
        true
    }

    /// What page `route` reads of the second it shows beside its charts, and the Apps its Top apps
    /// cards rank there. The Apps page reads its list of Apps instead.
    fn read_summary(&self, route: &str) -> Result<(Option<Value>, Option<SecondApps>), FilesError> {
        if route == APP_LIST_ROUTE {
            return Ok((None, None));
        }
        if route == COMPUTER_ROUTE {
            return Ok((self.computer_summary(), None));
        }
        let rankings = page_rankings(route, self.seconds_points(), self.shown())?;
        Ok((Some(self.readouts(rankings.as_ref())), rankings))
    }

    /// The Apps a board lists at the second the page shows, none where it shows the newest. The
    /// charts gave the Apps their colors, so this follows them.
    fn read_board_second(&self) -> Result<Option<BoardTable>, ReadError> {
        let Some(second) = self.read_second else {
            return Ok(None);
        };
        // A read of a second apart asks nothing the charts' read of seconds holds already.
        let asked = if self.points.level() == Level::Second {
            &self.points
        } else {
            self.seconds_points()
        };
        let points = (self.seconds_points(), asked);
        self.app_colors
            .board_table_at(points, (second, self.shown()), &self.table_listed)
            .map(Some)
    }

    /// The name of the reading the readouts read, none where they read none.
    fn shown(&self) -> Option<ReadingName> {
        shown_name(self.seconds_points(), self.read_second, self.read_name)
    }
}

/// The Apps the Top apps cards of page `route` rank, none on a board, whose table lists them all.
fn page_rankings(
    route: &str,
    points: &Points,
    shown: Option<ReadingName>,
) -> Result<Option<SecondApps>, FilesError> {
    if route == EVERYTHING_ROUTE {
        return Ok(None);
    }
    second_apps(points, shown)
}

/// Keep the default context for zooming and inspecting short ranges.
/// Wider charts need every second up to the heatmap's one-hour limit.
fn heatmap_window(seconds: &std::ops::Range<u64>) -> std::ops::Range<u64> {
    let span =
        (seconds.end - seconds.start).clamp(crate::time_range::HISTORY_SECONDS, CONTEXT_SECONDS);
    seconds.end.saturating_sub(span)..seconds.end
}

impl FilesChart {
    /// Read again if the bars or heatmap need more logical CPUs. Report
    /// whether the selected reading changed.
    fn cores_draw(
        &mut self,
        laid: Laid,
        seconds: &std::ops::Range<u64>,
        now_second: u64,
        groups: &GroupsRead<'_>,
    ) -> Result<bool, FilesError> {
        // The newest summary can end after the last tick. Match the time
        // axis the window shows, even in the middle of a summary span.
        let window = match (laid, self.newest_wall_ns) {
            (Laid::Newest(range), Some(wall)) => {
                heatmap_window(&self.range_seconds(range, wall / NANOSECONDS_PER_SECOND))
            }
            _ => heatmap_window(seconds),
        };
        let cpus = match self.cores_draw_read(&window)? {
            CoresDrawn::Drawn(changed) => return Ok(changed),
            CoresDrawn::Short(cpus) => cpus,
        };

        self.page.cores.cpus = cpus;
        self.read_files(seconds, now_second, groups)?;
        match self.cores_draw_read(&window)? {
            CoresDrawn::Drawn(changed) => Ok(changed),
            CoresDrawn::Short(_) => Err(FilesError::Chart(
                "The count of logical CPUs grew while the files were read".into(),
            )),
        }
    }

    /// Reuse the charts' readings when they already hold individual seconds.
    fn cores_draw_read(&mut self, window: &std::ops::Range<u64>) -> Result<CoresDrawn, FilesError> {
        let heatmap = if self.page.points.level() == Level::Second {
            CPUHistory::from_files(&self.page.points, window, self.page.cores.cpus)
                .map_err(FilesError::Chart)?
        } else {
            self.page.cores.heatmap_read(&self.page.recording, window)?
        };

        let bars = seconds_of(&self.page.points, &self.page.seconds, self.read_second);
        let shown = shown_of(bars, self.read_second, self.read_name);
        self.page.cores.draw(heatmap, bars, shown)
    }
}

impl Page {
    /// What the readouts read of the newest second they read, the chosen second or else the newest
    /// the charts drew, keyed as the summary of a second keys them. Where they read no second, each
    /// line reads the highest the charts' spans keep of the reading the page named, and every other
    /// reading is none. The chip's levels are then those the charts name, since a second with no
    /// reading has no Mac of its own.
    fn readouts(&self, rankings: Option<&SecondApps>) -> Value {
        let mut summary = self.second_readouts(rankings);
        if let Some(fans) = summary["fan_rpm"].as_array_mut() {
            let measured = fans.iter().rposition(Value::is_number).map_or(0, |i| i + 1);
            fans.truncate(self.fan_count.max(measured));
        }
        summary
    }

    fn second_readouts(&self, rankings: Option<&SecondApps>) -> Value {
        let seconds = self.seconds_points();
        let Some(shown) = shown_of(seconds, self.read_second, self.read_name) else {
            let beside = BesideLines {
                facts: self.points.facts(),
                apps_watts: None,
                states: None,
            };
            let mut summary = readout_summary_of(&beside, |line| self.readouts_named_high(line));
            self.facts_put(&mut summary, |line| self.readouts_named_high(line));
            return summary;
        };

        let power = rankings
            .filter(|_| self.route == "energy")
            .and_then(|apps| apps.power.as_ref());
        let mut summary = readout_summary(seconds, shown, power);
        self.facts_put(&mut summary, |line| seconds.value(shown, line));
        if self.route == "gpu" {
            for (key, _, line) in GPU_DRIVER_DETAILS {
                let value = seconds.unsigned_value(shown, line);
                summary[key] = Value::from(value);
            }
        }
        summary
    }

    /// Puts what the rows under a board's graphs say in `summary`, in the order of each graph's
    /// facts under its id.
    fn facts_put(&self, summary: &mut Value, value: impl Fn(Line) -> Option<f64>) {
        if self.route != EVERYTHING_ROUTE {
            return;
        }
        for graph in self.graphs.iter() {
            let facts = graph.facts.iter().map(|fact| value(fact.reading.line));
            summary["facts"][&graph.id] = facts.collect();
        }
    }

    /// The facts the Computer page shows, keyed as the summary of a second keys them: those of the
    /// Mac that recorded the second the readouts read, or where they read none, those the charts
    /// name, since a second with no reading has no Mac of its own. None before any file the read
    /// took a point from, since no Mac has recorded facts yet.
    fn computer_summary(&self) -> Option<Value> {
        let seconds = self.seconds_points();
        let facts = match shown_of(seconds, self.read_second, self.read_name) {
            Some(_) => seconds.facts(),
            None => self.points.facts(),
        }?;

        let beside = BesideLines {
            facts: Some(facts),
            apps_watts: None,
            states: None,
        };
        Some(readout_summary_of(&beside, |_| None))
    }

    /// The highest of `line` a span of the charts keeps where that highest is the reading the
    /// page named, none where no span keeps it. A span keeps its highest after retention deletes
    /// the minute file of the reading's second, since a span's hour outlives its minutes.
    fn readouts_named_high(&self, line: Line) -> Option<f64> {
        let name = self.read_name?;
        if self.points.lines().contains(&line) {
            (0..self.points.count())
                .filter_map(|index| self.points.high(index, line))
                .find(|high| high.name == name)
                .map(|high| high.value)
        } else {
            None
        }
    }
}

impl FilesChart {
    /// Summary ranges also need the channels behind the fan mean. A missing speed at
    /// the selected second must leave a gap in its row, not remove the row.
    fn range_lines(&self, level: Level, charts: Shown<'_>) -> Vec<Line> {
        let mut lines = page_lines(self.page_of(), charts);
        if level == Level::Second {
            lines_join(&mut lines, self.seconds_lines_read());
        } else if matches!(self.route, "overview" | "energy") {
            let fans = (0..recording_files::machine::FANS_MAX).map(Line::FanSpeed);
            lines_join(&mut lines, fans.collect());
        }
        lines
    }

    /// The minute cache matches both the lines and the order of the App measures.
    /// Keep both stable as Overview scrolls. Its readouts already need every App
    /// measure at second resolution. Summaries still read only the visible charts.
    fn charts_for_range(&self, level: Level) -> Shown<'_> {
        if matches!(self.route, "overview" | EVERYTHING_ROUTE) && level == Level::Second {
            Shown::Every
        } else {
            self.read_charts()
        }
    }

    /// The charts the last read read for.
    fn read_charts(&self) -> Shown<'_> {
        self.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn)
    }

    /// Whether the last read read for every chart and the plot width the last frame drew, and for
    /// what the page `chosen`. A read for more charts than the frame drew serves it, since each
    /// chart it drew holds its readings, and so does one for every chart of the frame's page.
    fn read_for_frame(&self, chosen: &Chosen<'_>) -> bool {
        self.read_for_layout() && self.read_for_selection(chosen)
    }

    /// Whether the last read read for every chart and the plot width the last frame drew.
    fn read_for_layout(&self) -> bool {
        let charts_read = match self.window.drawn_of(self.route) {
            Some(drawn) => match &self.read_shown {
                Some(read) => drawn.is_subset(read),
                // A read of every chart asked for the owners of those on the page alone.
                None => self.owners.asked.answers(&self.graphs, Shown::Drawn(drawn)),
            },
            None => self.read_shown.as_ref().is_none_or(BTreeSet::is_empty),
        };
        charts_read && self.read_pixels == self.window.plot_pixels
    }

    fn read_for_selection(&self, chosen: &Chosen<'_>) -> bool {
        if self.opening_wake {
            return false;
        }

        if let Some(pending) = &self.pending {
            return self.read_app.as_ref() == chosen.app && pending.matches(chosen);
        }

        self.read_app.as_ref() == chosen.app
            && self.read_executable.as_deref() == chosen.executable
            && self.read_second == chosen.second
            && self.read_name == chosen.name
    }

    /// Short charts draw only whole spans, including the newest ten-second
    /// span. On longer ranges anchor navigation to the last recorded tick
    /// since its summary can extend minutes or hours beyond it.
    fn range_last(&self, seconds: &std::ops::Range<u64>) -> Option<u64> {
        if seconds.end - seconds.start > crate::time_range::LOADED_SECONDS
            && let Some(wall) = self.newest_wall_ns
        {
            return Some(wall / NANOSECONDS_PER_SECOND);
        }
        newest_end(&self.points)?.checked_sub(1)
    }

    /// The seconds of `range` where `last` is the newest second.
    fn range_seconds(&self, range: Range, last: u64) -> std::ops::Range<u64> {
        let anchor = Anchor {
            selected: last,
            context_last: last,
            reach_seconds: self.reach_seconds(),
        };
        let TimeWindow { first, span } = range.window(&anchor);
        first..first + span
    }

    /// Never extend a chart before its recording's retention has been read.
    fn reach_seconds(&self) -> u64 {
        self.retention_seconds
            .unwrap_or(crate::time_range::LOADED_SECONDS)
            .min(self.window.reach_limit)
    }

    /// Times the second the last changed read drew to the frame that draws it at `rendered`.
    fn rendered(&mut self, rendered: SystemTime) {
        let Some(drawn) = self.drawn.take() else {
            return;
        };

        match rendered_ns(rendered) {
            Ok(rendered_ns) => self.window.timings.push(drawn.timing(rendered_ns)),
            Err(error) => self.error = Some(error),
        }
    }

    /// How long each second the charts drew took to reach them, and why the charts may not be
    /// current.
    fn report(&self) -> Value {
        let mut report = self.window.timings.report();
        report["error"] = self.error.as_ref().map(ToString::to_string).into();
        report
    }
}

/// When a frame drew the charts, in nanoseconds since the epoch.
fn rendered_ns(rendered: SystemTime) -> Result<u64, FilesError> {
    u64::try_from(since_epoch(rendered)?.as_nanos())
        .map_err(|error| FilesError::Chart(format!("Clock unavailable: {error}")))
}

/// How long after the epoch `time` is, refused where the clock reads before it.
fn since_epoch(time: SystemTime) -> Result<Duration, FilesError> {
    time.duration_since(UNIX_EPOCH)
        .map_err(|error| FilesError::Chart(format!("Clock unavailable: {error}")))
}

/// Adds to `lines` each of `more` they do not hold.
fn lines_join(lines: &mut Vec<Line>, more: Vec<Line>) {
    for line in more {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
}

/// The pages whose readouts say macOS's thermal state, which no line holds.
const STATES_ROUTES: [&str; 3] = [EVERYTHING_ROUTE, "overview", "energy"];

/// The process groups a read asks for: the key of the App whose groups they are, and the measures
/// of `MEASURES` it ranks them under.
struct GroupsAsked<'a> {
    app: &'a (KeyKind, Vec<u8>),
    measures: &'a [usize],
}

/// The App whose process groups a read takes, if any, and which groups the page chose.
struct GroupsRead<'a> {
    app: Option<&'a (KeyKind, Vec<u8>)>,
    chosen: &'a ChosenGroups,
}

/// What a read asks points to hold: the lines, the measures of `MEASURES` it ranks the Apps
/// under, the one App it reads alone under them, none where it reads every App, and the process
/// groups it ranks, none where it ranks none, and what a board's graphs ask for themselves.
struct PointsAsked<'a> {
    lines: &'a [Line],
    states: bool,
    temperatures: bool,
    app_measures: &'a [usize],
    app_alone: Option<&'a (KeyKind, Vec<u8>)>,
    groups: Option<GroupsAsked<'a>>,
    questions: Vec<Question>,
}

/// The process groups of App `app` a read asks for under `measures`, none where it names no App or
/// asks for no measure.
fn groups_asked<'a>(
    app: Option<&'a (KeyKind, Vec<u8>)>,
    measures: &'a [usize],
) -> Option<GroupsAsked<'a>> {
    app.filter(|_| !measures.is_empty())
        .map(|app| GroupsAsked { app, measures })
}

/// Makes `points` hold what `wanted` holds, keeping them where they already do, so a read reuses
/// their room.
fn points_holding(points: &mut Points, wanted: Points) {
    if !points.reads_as(&wanted) {
        *points = wanted;
    }
}

/// Points that hold what `asked` asks for.
fn points_of(asked: PointsAsked<'_>) -> Points {
    let points = if asked.app_measures.is_empty() {
        Points::new(asked.lines)
    } else if let Some(app) = asked.app_alone {
        Points::with_app_alone(asked.lines, app.clone(), asked.app_measures)
    } else {
        Points::with_apps(asked.lines, asked.app_measures)
    };
    let points = if asked.states {
        points.with_states()
    } else {
        points
    };
    let points = if asked.temperatures {
        points.with_temperatures()
    } else {
        points
    };
    let points = match &asked.groups {
        Some(groups) => points.with_groups(groups.app.clone(), groups.measures),
        None => points,
    };
    asked.questions.into_iter().fold(points, Points::asking)
}

/// The seconds the readouts and the bars read: the charts' `points` where those are
/// seconds and the page chose no second, and `seconds`, read apart from them, where it chose
/// second `chosen` or the charts read spans.
fn seconds_of<'points>(
    points: &'points Points,
    seconds: &'points Points,
    chosen: Option<u64>,
) -> &'points Points {
    if chosen.is_none() && points.level() == Level::Second {
        points
    } else {
        seconds
    }
}

/// When the tick took the newest of `seconds`, readings of the second level, none where they
/// hold none.
fn newest_reading_wall_ns(seconds: &Points) -> Option<u64> {
    let newest = seconds.count().checked_sub(1)?;
    Some(seconds.place(newest).wall_ns)
}

/// The name of the reading among `seconds` the page shows, as `shown_of` finds it.
fn shown_name(
    seconds: &Points,
    chosen: Option<u64>,
    name: Option<ReadingName>,
) -> Option<ReadingName> {
    let shown = shown_of(seconds, chosen, name)?;
    Some(seconds.place(shown).name())
}

/// The index among `seconds` of the reading the page shows: where it chose second `chosen`, the
/// reading of it `name` names, or the newest reading of it where `name` names none, and
/// otherwise the newest reading. None where `seconds` hold no such reading.
fn shown_of(seconds: &Points, chosen: Option<u64>, name: Option<ReadingName>) -> Option<usize> {
    let newest = seconds.count().checked_sub(1)?;
    let Some(chosen) = chosen else {
        return Some(newest);
    };

    let mut of_chosen = (0..=newest)
        .rev()
        .skip_while(|&index| seconds.wall_second(index) > chosen)
        .take_while(|&index| seconds.wall_second(index) == chosen);
    match name {
        Some(name) => of_chosen.find(|&index| seconds.place(index).name() == name),
        None => of_chosen.next(),
    }
}
