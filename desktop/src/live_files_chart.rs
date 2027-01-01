//! The charts of the dashboards a window given `--files` draws from the recording's files.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{Context, Pixels, Window};
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::level::{Level, level_for};
use recording_files::lines::Line;
use recording_files::read::{
    OpenFilesDecoded, Points, Question, Reader, ReadingName, Temperatures, recording_check,
    retained_window,
};
use serde_json::Value;

use super::hold::Hold;
use super::{LiveDashboard, Presence, zoom_panel};
use crate::chart_axes::TimeWindow;
use crate::charts::condense::Condense;
use crate::data::Panel;
use crate::live_graphs::{Graph, Graphs, shipped};
use crate::live_hover::{Preview, Target};
use crate::live_let_go::Kept;
use crate::live_projection::files_projection::{
    AppColors, cpu_count, fastest_name, files_seconds_shown, files_spans_over, files_whole_spans,
    point_value,
};
use crate::live_projection::{
    AppKeyed, BoardLeaders, BoardRanks, BoardTable, OwnersDrawn, PLOT_PIXELS, PacedRange,
    RangeRead, Shown, StackRoom, TableList, TableListed, WholeRanged, app_measures, board_ranked,
    files_point_index, files_point_seconds, newest_end, page_lines, page_panels, readout_lines,
    readout_summary, readout_summary_of,
};
use crate::live_request::Request;
use crate::live_sensors::SensorsListed;
use crate::live_source_mode::SourceMode;
use crate::time_range::{Anchor, Range};
use between::Between;
use board_ends::{RangeEnd, range_ends};
use board_finer::Finer;
use board_held::BoardHeld;
use board_opened::BoardOpened;
use board_owners::BoardOwners;
use board_processes::{BoardProcesses, ProcessesUnlisted};
use board_programs::{BoardPrograms, ProgramsAsked};
use board_rest::BoardRest;
pub(crate) use board_used::AppsUsed;
pub(super) use inspection::ProcessReads;
pub(crate) use inspection::Wanted;
use pending::{PageControls, Pending};
use readers::Readers;
use resumed::Resumed;
use timings::{FilesTiming, FilesTimings};
use watch::{FilesWatch, Signal};

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
/// How far the files' newest reading trails the clock's second while they follow the Mac, since
/// the tick of a second lands in them during the next.
const NEWEST_TRAIL_SECONDS: u64 = 1;
/// A window reaches back at most a week.
const HISTORY_DAYS_MAX: usize = 7;
const HISTORY_SECONDS_MAX: u64 = 7 * 86_400;

/// A summary merges overlapping runs. Allow for the preceding second and both
/// partial spans even when the display has more pixels than the chart has slots.
fn chart_level(seconds: u64, pixels: u32) -> Level {
    let preferred = level_for(seconds, pixels);
    for level in Level::ALL {
        let read = seconds + 2 * reach_margin(seconds) + NEWEST_TRAIL_SECONDS;
        let spans = read.div_ceil(level.span_seconds()) + 1;
        if level >= preferred
            && usize::try_from(spans).is_ok_and(|count| count <= crate::data::LIVE_SAMPLE_LIMIT)
        {
            return level;
        }
    }
    unreachable!("even a week fits in hourly spans");
}

/// The longest range whose every second a board reads. Reading them costs little so far, and an
/// App that starts or stops keeps its second.
const BOARD_SECONDS_MAX: u64 = 1_800;

/// What a board of charts `points_wide` reads: the widest spans no wider than the time one point of
/// its widest chart stands for, so every range past `BOARD_SECONDS_MAX` reads about as many. A
/// board ranks every App under four measures each second, and finer spans would cost more to rank
/// without a difference in what it draws.
/// A point that draws a part of its seconds needs several readings to pick it from.
fn board_level(seconds: u64, points_wide: u32, condense: Condense) -> Level {
    let finest = chart_level(seconds, u32::MAX);
    if seconds <= BOARD_SECONDS_MAX {
        return finest;
    }
    let drawn = crate::charts::board_span_seconds(seconds, points_wide);
    Level::ALL
        .into_iter()
        .rfind(|level| level.span_seconds() * condense.readings_min() <= drawn)
        .map_or(finest, |level| level.max(finest))
}

/// The level after `level`, none after the coarsest.
fn coarser(level: Level) -> Option<Level> {
    Level::ALL.into_iter().find(|coarser| *coarser > level)
}

#[path = "live_files_between.rs"]
mod between;
#[cfg(test)]
#[path = "live_files_between_tests.rs"]
mod between_tests;
#[path = "live_board_ends.rs"]
mod board_ends;
#[path = "live_board_finer.rs"]
mod board_finer;
#[path = "live_board_glance.rs"]
mod board_glance;
#[path = "live_board_held.rs"]
mod board_held;
#[cfg(test)]
#[path = "live_board_input_tests.rs"]
mod board_input_tests;
#[path = "live_board_opened.rs"]
mod board_opened;
#[path = "live_board_owners.rs"]
mod board_owners;
#[path = "live_board_processes.rs"]
mod board_processes;
#[path = "live_board_programs.rs"]
pub(crate) mod board_programs;
#[path = "live_board_rest.rs"]
mod board_rest;
#[cfg(test)]
#[path = "live_board_rest_tests.rs"]
mod board_rest_tests;
#[path = "live_board_used.rs"]
mod board_used;
#[cfg(test)]
#[path = "live_files_everything_tests.rs"]
mod everything_tests;
#[cfg(test)]
#[path = "live_files_hold_tests.rs"]
mod hold_tests;
#[cfg(test)]
#[path = "live_files_hover_tests.rs"]
mod hover_tests;
#[path = "live_process_inspection.rs"]
mod inspection;
#[cfg(test)]
#[cfg(feature = "automation")]
#[path = "live_files_kinds_tests.rs"]
mod kinds_tests;
#[cfg(test)]
#[cfg(feature = "automation")]
#[path = "live_files_let_go_tests.rs"]
mod let_go_tests;
#[cfg(test)]
#[path = "live_files_open_tests.rs"]
mod open_tests;
#[path = "live_page_pending.rs"]
mod pending;
#[path = "live_files_readers.rs"]
mod readers;
#[cfg(test)]
#[path = "live_files_recordings_tests.rs"]
mod recordings;
#[cfg(all(test, feature = "automation"))]
#[path = "live_files_resume_tests.rs"]
mod resume_tests;
#[path = "live_files_resumed.rs"]
mod resumed;
#[cfg(test)]
#[path = "live_files_retention_tests.rs"]
mod retention_tests;
#[cfg(test)]
#[path = "live_files_span_hover_tests.rs"]
mod span_hover_tests;
#[cfg(test)]
#[path = "live_files_chart_tests.rs"]
mod tests;
#[path = "live_files_timings.rs"]
mod timings;
#[cfg(test)]
#[path = "live_files_unread_apps_tests.rs"]
mod unread_apps_tests;
#[cfg(test)]
#[path = "live_files_view_tests.rs"]
mod view_tests;
#[path = "live_files_watch.rs"]
mod watch;
#[path = "live_files_work.rs"]
mod work;
pub(crate) use work::LONG_READ;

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
        self.process_reads.borrow_mut().cancel();
        self.files_chart.take().map(FilesChart::closed)
    }

    /// The recording whose files draw the pages they draw, the live one or one the user opened:
    /// none where the page draws none from the files.
    pub(crate) fn files_shown_recording(&self) -> Option<&Path> {
        self.files_chart
            .as_ref()
            .map(|chart| chart.recording.as_path())
    }

    /// The recording shown and a new reader of it, which shares what the page's own readers
    /// decoded of the open files and no other file.
    pub(crate) fn files_reader_beside(&self) -> Option<(PathBuf, Reader)> {
        let chart = self.files_chart.as_ref()?;
        Some((chart.recording.clone(), chart.readers.beside()))
    }

    /// The highest `source` read within wall seconds `within`, and the second it was read at, where
    /// the charts read spans, each of which keeps its own.
    pub(crate) fn files_span_highest(
        &self,
        (source, divisor): (Line, f32),
        within: &std::ops::Range<u64>,
    ) -> Option<(f32, u64)> {
        let points = self.files_chart_shown()?.graphed();
        if points.level() == Level::Second || !points.lines().contains(&source) {
            return None;
        }
        let indices = points.count_before(within.start)..points.count_before(within.end);
        let highs = indices.filter_map(|index| points.high(index, source));
        // The first of equals, as over seconds.
        let highest =
            highs.reduce(|high, next| if next.value > high.value { next } else { high })?;
        Some((highest.value.to_f32()? / divisor, highest.name.wall_second))
    }

    /// The second This Mac's facts and its sensors were read at, none where they follow the newest.
    pub(crate) fn readouts_second(&self) -> Option<u64> {
        self.files_chart_shown()?.readouts_second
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
        let Some(chart) = &mut self.files_chart else {
            unreachable!("only a window the files draw opens their recording");
        };

        let mut next = chart.prepare_open(recording.clone());
        let range = self.range.for_another_recording();
        let job = work::open_job(chart, &mut next, range);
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

                        page.process_reads.borrow_mut().cancel();
                        std::mem::swap(&mut next.window, &mut chart.window);
                        *chart = next;
                        page.range = range;
                        page.recording_show_newest(period);
                        if settings {
                            page.open_settings_space(cx);
                        }
                        let controls = PageControls::of(page);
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

        self.process_reads.borrow_mut().cancel();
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
        let covered = self.settings.open || self.inspecting_processes();
        if covered && let Some(chart) = &mut self.files_chart {
            chart.covered = true;
            // The first frame back waits for what was recorded meanwhile, as for a press.
            chart.asked = None;
        }
        self.files_between_tick(cx);
        if self.settings.open {
            return;
        }
        if !self.files_chart_draws() {
            if let Some(chart) = &mut self.files_chart {
                chart.watch_let_go();
            }
            if self.presence.visible() {
                let now = cx.background_executor().now();
                if self.process_reads.borrow_mut().long_begins(now) {
                    cx.notify();
                }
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
        let starts = crate::live_launch::collector_starts(cx);
        let current = self.files_loading()
            || self.files_chart_shown().is_some_and(|chart| {
                chart.watch_follows()
                    // A recorder that could not start changes no file, so nothing else ends the
                    // wait for its first second.
                    && (chart.starts_at.is_none() || starts)
                    && (chart.read_for_frame(&chosen) || self.preview_awaiting_reply())
            });
        if !current {
            self.files_chart_read(cx);
        }
    }

    /// An opening window can draw before macOS reports it shown. Ask for a frame
    /// so the next draw reads every change since the opening read, even if the
    /// recording stops here. A hidden window still waits for the next show.
    pub(crate) fn files_chart_wake(&mut self, cx: &mut Context<Self>) {
        if self.settings.open || self.presence == Presence::Opening {
            if let Some(chart) = &mut self.files_chart {
                // Nothing reads the page read ahead on meanwhile, so it would show an older second.
                chart.ahead = None;
                if !std::mem::replace(&mut chart.opening_wake, true) {
                    cx.notify();
                }
            }
        } else {
            if let Some(chart) = &mut self.files_chart {
                chart.board_rest_end_due();
            }
            self.files_chart_read(cx);
            self.files_ahead_follow(cx);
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

    /// Has the next read take every chart that stands on the page, since which of them lie in view
    /// is known only once a frame has shown it.
    pub(crate) fn files_chart_unlaid(&mut self) {
        let placed = self.board_placed();
        if let Some(chart) = &mut self.files_chart {
            chart.window.shown = Some(placed);
            chart.window.plot_points = chart.window.plot_points_of(&self.request.route);
        }
    }

    /// The same for a page whose modules just changed their widths, as they do beside the graphs
    /// an edit offers, at those the next frame draws. Read at the width of the last frame, a long
    /// range would be read twice.
    pub(crate) fn files_chart_relaid(&mut self) {
        let widest = self.board_plot_widths().into_values().reduce(Pixels::max);
        self.files_chart_unlaid();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        if let Some(points) = widest.and_then(|width| f32::from(width).round().to_u32()) {
            chart.window.plot_drawn(&self.request.route, points.max(1));
        }
    }

    /// Queue the latest controls. Wake the window to show pending selections.
    /// The worker requests another frame only when the answer changed.
    pub(crate) fn files_chart_read(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.files_chart_draws() {
            return false;
        }

        // A frame before the reply to a page that shows what it was asked for would be the same
        // frame again, once a second.
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let shown = self
            .files_chart_shown()
            .is_some_and(|chart| chart.read_since_hidden && chart.read_for_frame(&chosen));
        let changed = self.files_schedule(true, cx);
        if changed && !shown {
            cx.notify();
        }
        changed
    }

    fn files_schedule(&mut self, refresh: bool, cx: &mut Context<Self>) -> bool {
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

        let preview = self.preview_awaiting_reply();
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let asked = PageControls::of(self);
        if let Some(chart) = &mut self.files_chart {
            if !chart.read_since_hidden && chart.last_read != LastRead::Pending {
                // A wake before the first frame just requests that frame.
                return refresh || self.files_chart_read_page(cx);
            }
            // The plot of a hold ends soon after the second it began at, which is not the newest
            // once the page is let go of.
            let resumes = chart.controls.is_some_and(|shown| asked.resumes(shown));
            // An append can also arrive between a move and its frame. Show
            // that second from the plot while the worker reads the append.
            if !resumes
                && (!refresh || preview)
                // A pointer can cross a gap and reach a recorded span while the gap's
                // read is still in flight. Never reuse that plot across a change of range or hold.
                && chart.pending.as_ref().is_none_or(|pending| {
                    preview
                        && chart.points.level() != Level::Second
                        && pending.controls.same_view(asked)
                })
                && chart.select_in_range(&chosen)
            {
                chart.pending = None;
                // A second selected locally has a cursor even before its read comes back.
                // Keep it with the point if the next move reaches a gap.
                if preview && chart.points.level() != Level::Second {
                    chart.controls = Some(asked);
                }
                // The plot gives immediate feedback. Check access, boot facts
                // and the preceding CPU interval once the preview settles.
                let defer =
                    preview && !refresh && chart.watch_follows() && chart.read_for_frame(&chosen);
                self.rebuild();
                if defer {
                    self.check_after_preview(cx);
                    return true;
                }
            } else {
                chart.begin_page_update(&chosen, asked);
            }
        }
        self.schedule_page(refresh, cx)
    }

    fn publish_page(&mut self, finished: work::Finished) -> bool {
        let Some(chart) = &mut self.files_chart else {
            return false;
        };

        chart.pending = None;
        let previous = chart.last_read;
        let inputs = chart.coverage_inputs();
        let (directories_changed, watched, read) = finished.publish(chart);
        let preview = chart.range_readout;
        let drawn_changed = directories_changed
            || inputs != chart.coverage_inputs()
            || read == Ok(true)
            || chart.last_read != previous;
        let failure = read.as_ref().err().map(ToString::to_string);
        // A read that failed leaves the charts older than a watch that failed does, so its error
        // shows first.
        let error = read.as_ref().err().cloned().or(watched.err());
        let error_changed = chart.error != error;
        chart.error = error;
        // The range can fill another length with what was just read.
        let controls = PageControls::of(self);
        if let Some(chart) = &mut self.files_chart {
            chart.controls = Some(controls);
        }

        if read.is_err() && drawn_changed {
            // The window keeps its own panels and inspector. A failed read
            // must not put yesterday's plot under an empty or failed readout.
            self.panels.clear();
            self.refresh_chart_inspector();
        }
        let shown_read = !preview && self.files_chart_read_shown(failure);
        if drawn_changed {
            self.rebuild();
        }

        drawn_changed || error_changed || shown_read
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
        self.process_reads.borrow_mut().cancel();
        self.plots.leave();
        if let Some(chart) = &mut self.files_chart {
            chart.pending = None;
            chart.work = work::Queue::default();
            chart.ahead = None;
            chart.between = Between::default();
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
        self.rebuild();
    }

    /// Completes the reading of the second the files just read for, which brings its readings,
    /// or with the read's `failure` where it failed: the hover's, whose timing it ends, or else
    /// the hold's. Whether the page says otherwise than before why it failed, since a complete
    /// reading looks like the one the charts' points gave.
    fn files_chart_read_shown(&mut self, failure: Option<String>) -> bool {
        if let Some(hover) = &mut self.preview {
            let changed = hover.failure != failure;
            hover.complete = true;
            hover.failure = failure;
            self.hover_timed();
            return changed;
        }
        let Some(hold) = &mut self.hold else {
            return false;
        };

        let changed = hold.reading.failure != failure;
        hold.reading.complete = true;
        hold.reading.failure = failure;
        changed
    }

    /// Reconcile the displayed reading before layout. A newly visible plot
    /// can ask for more series once layout tells us which plots were drawn.
    pub(crate) fn files_chart_measure(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The first frame after a retarget must not put a new cursor over
        // the old values or links. Plot geometry alone can wait for layout.
        if !self.settings.open {
            let needed = self.files_charts_needed();
            if let Some(shown) = self.files_chart_drawn() {
                shown.extend(needed);
            }
            if !self.files_chart_measure_read() {
                self.files_schedule(false, cx);
                self.programs_ready();
            }
            self.files_asked_ready(cx);
            self.started_ready(cx);
        }

        cx.defer_in(window, Self::files_chart_measure_drawn);
    }

    /// The charts the page needs the readings of wherever their plots lie, in view or not: those
    /// its other modules tell of, those the drawer offers, and the one whose readings the Data
    /// dialog shows.
    fn files_charts_needed(&self) -> BTreeSet<String> {
        let mut needed = self.board_charts_behind();
        needed.extend(self.edit_charts());
        needed.extend(self.chart_inspector_panel_id().map(str::to_owned));
        needed
    }

    /// The charts the next read is for, none before a frame drew any.
    fn files_chart_drawn(&mut self) -> Option<&mut BTreeSet<String>> {
        self.files_chart.as_mut()?.window.shown.as_mut()
    }

    /// Whether the files were read for what the page shows since anything covered it.
    fn files_chart_measure_read(&self) -> bool {
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let needed = self.files_charts_needed();
        self.files_chart.as_ref().is_some_and(|chart| {
            chart.read_since_hidden
                && !chart.covered
                && chart.read_for_charts(&needed)
                && chart.read_for_selection(&chosen)
                && chart.programs_asked == self.programs_asked()
                && chart.table_listed.serves(&self.table_listed())
                && chart.sensors_listed == self.sensors_listed()
                && chart.condense == self.board.condense
                && chart.laid == Some(self.page_laid())
                && chart.app_colors.board_singled() == self.board_singled()
                && (chart.depth == Depth::Full || self.glances())
        })
    }

    /// Whether the page holds the readings of everything it was asked for.
    fn files_answer_shown(&self) -> bool {
        // The dashboards the app comes with share their graphs, and each places others.
        let placed = self.board_placed();
        let shown = self.files_chart_shown();
        shown.is_some_and(|chart| chart.placed == placed)
            && !self.page_updating()
            && self.files_chart_measure_read()
            && (self.programs_asked().is_none() || self.board_programs().is_some())
    }

    /// Has the files read for every chart of the dashboard and of the drawer beside it, those out
    /// of view too, since a scroll would show them empty until they were read, and reading them
    /// costs little beside those in view. They are read for the widest plot among them all, in
    /// points, since the charts place their readings by points, at once where they were read for
    /// others, since nothing else may ask for the next frame. A frame that drew no chart, such as
    /// one of the settings, and a width no count holds leave what the files are read for.
    fn files_chart_measure_drawn(&mut self, _: &mut Window, cx: &mut Context<Self>) {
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
        let mut drawn = self.plots.drawn_ids();
        drawn.extend(self.board_placed());
        drawn.extend(self.files_charts_needed());
        let inspected = self.inspected_chart().map(str::to_owned);
        let width = self.files_plot_widest().map(f32::from);
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        if !drawn.is_empty() {
            chart.window.shown = Some(drawn);
        }
        if let Some(points) = width.and_then(|width| width.round().to_u32()) {
            chart.window.plot_drawn(&self.request.route, points.max(1));
        }

        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        // A read that changes nothing leaves the page as this frame drew it, such as one for a
        // plot width whose spans are those of the width the charts were read for.
        if (chart.read_for_frame(&chosen) && (inspected.is_none() || inspected == chart.inspected))
            || !self.files_schedule(false, cx)
        {
            #[cfg(feature = "automation")]
            self.measure_files_frame_drawn();
        }
    }

    /// The width of the widest plot the page places, in view or not, or the last frame drew beside
    /// it, none where that frame drew none. Those out of view count, since a scroll past the widest
    /// would else read the range again for the rest, and once more on the way back.
    fn files_plot_widest(&self) -> Option<Pixels> {
        let drawn = self.plots.widest()?;
        let placed = self.board_plot_widths().into_values();
        Some(placed.fold(drawn, Pixels::max))
    }

    fn inspected_chart(&self) -> Option<&str> {
        let id = self.chart_inspector_panel_id()?;
        let panel = self.panels.iter().find(|panel| panel.id == id)?;
        if panel.lines.iter().any(|line| line.owner.is_some()) {
            return Some(id);
        }

        let stride = self.files_chart_shown()?.graphed().level().span_seconds();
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

        // Moving the pointer changes the readouts, but the plots can keep their pictures if
        // they still have the same panels. Zooming again would copy every line of every chart.
        let view = self.view_window();
        let same = self.panels.len() == chart.panels.len()
            && self.panel_sources.len() == chart.panels.len()
            && chart.panels.iter().enumerate().all(|(index, source)| {
                self.panel_sources[index].as_ptr() == Rc::as_ptr(source)
                    && self.panels[index].window == source.window.map(|old| view.unwrap_or(old))
            });
        if !same {
            let mut panels = chart.panels.clone();
            if let Some(window) = view {
                for panel in &mut panels {
                    zoom_panel(panel, window);
                }
            }
            self.panel_sources = chart.panels.iter().map(Rc::downgrade).collect();
            self.panels = panels;
        }
        self.refresh_chart_inspector();
    }

    /// The readings of the second the page shows, the second it holds or else the newest second the
    /// files' charts drew, keyed as the summary of a second keys them, which the page's readouts
    /// read: none where the files draw none of the page's charts, and none before they first read
    /// for the page.
    pub(crate) fn files_summary(&self) -> Option<&Value> {
        let read = self.files_chart_shown()?.summary.as_ref();
        self.files_between_summary().or(read)
    }

    /// What the row under `graph` says of the whole range the charts show, in the order of the
    /// graph's facts: the mean of each reading, over the seconds Where it went counts, and the
    /// highest a state reached, since states have no mean. None before the files first read for the
    /// page.
    pub(crate) fn files_board_facts_range(&self, graph: &Graph) -> Option<Vec<Option<f64>>> {
        self.files_chart_shown()?;
        let facts = graph.facts.iter().map(|fact| {
            let ranged = self.files_board_line_range(fact.reading.line)?;
            let states = fact.reading.units.format.names_states();
            Some(if states { ranged.highest } else { ranged.mean })
        });
        Some(facts.collect())
    }

    /// How many cores the Mac that made the recording has, none before a read says.
    pub(crate) fn files_cores(&self) -> Option<u64> {
        cpu_count(self.files_chart.as_ref()?.graphed())
    }

    /// What that Mac calls its fastest cores, none before a read says.
    pub(crate) fn files_fastest_name(&self) -> Option<String> {
        fastest_name(self.files_chart.as_ref()?.graphed())
    }

    /// What each temperature sensor read at the second a board shows. While another second is
    /// read it stays, as every other reading of the board does.
    pub(crate) fn files_board_temperatures(&self) -> Option<&Temperatures> {
        self.files_chart_shown()?.temperatures()
    }

    /// Whether the charts follow a recorder that has yet to give them a second tick. A rate has no
    /// reading before that one, so until then the board waits rather than say of each graph that it
    /// has none.
    pub(crate) fn files_begin(&self) -> bool {
        let chart = self.files_chart_shown();
        chart.is_some_and(|chart| chart.graphed().count() <= 1) && self.files_go_on()
    }

    /// The same where the charts may hold readings from before a pause, which stay in view while
    /// the board gives none of them as the Mac's now.
    pub(crate) fn files_go_on(&self) -> bool {
        let Some(chart) = self
            .files_chart_shown()
            .filter(|_| self.following_live_charts())
        else {
            return false;
        };
        // A recorder that stopped after its first tick has no second one to wait for.
        let stopped = self.files_newest_second().is_some_and(|newest| {
            let now = self.files_live_second();
            now.is_none_or(|now| now >= newest + super::LATE_SECONDS_MAX)
        });
        chart.newest_alone() && !stopped
    }

    /// The Apps the board lists, none before the files first read them: those of the second the
    /// user points at or picked, and otherwise the means over the range.
    pub(crate) fn files_board_table(&self) -> Option<&BoardTable> {
        if self.files_begin() {
            return None;
        }
        let chart = self.files_chart_shown()?;
        if self.board_table_shows() == TableList::Processes {
            return chart.board.processes.table(self.board_second_named());
        }

        let second = chart.board.second.as_ref();
        second
            .filter(|_| self.board_second_named())
            .or(chart.board.range.as_ref())
    }

    /// The list the last read brought beside the Apps, none before one.
    pub(crate) fn files_board_list(&self) -> Option<TableList> {
        Some(self.files_chart_shown()?.table_listed.list)
    }

    /// Why the board lists no process, none where it lists some, others or none yet.
    pub(crate) fn files_board_processes_unlisted(&self) -> Option<ProcessesUnlisted> {
        let listed = self.board_table_shows() == TableList::Processes;
        let chart = self.files_chart_shown().filter(|_| listed)?;
        chart.board.processes.unlisted(self.board_second_named())
    }

    /// Whether the board lists the processes of the range before, while those of this one are read.
    pub(crate) fn files_board_processes_awaited(&self) -> bool {
        let chart = self.files_chart_shown();
        chart.is_some_and(|chart| chart.board.processes.awaits() || chart.opened.awaits())
    }

    /// Whom the charts last read draw in which color, none before the files were read.
    pub(crate) fn files_app_colors(&self) -> Option<&AppColors> {
        Some(&self.files_chart_shown()?.app_colors)
    }

    /// The color each App has for good, also while the graphs of the page shown are still being
    /// read, none in a page that reads no files.
    pub(crate) fn files_app_colors_own(&self) -> Option<&AppColors> {
        Some(&self.files_chart.as_ref()?.app_colors)
    }

    /// Gives each App the color it has in `colors`, which others draw from too.
    pub(crate) fn files_colors_share(&mut self, colors: AppColors) {
        if let Some(chart) = &mut self.files_chart {
            assert!(chart.last_read == LastRead::Pending);
            assert!(!chart.work.pending());
            chart.app_colors = colors;
        }
    }

    /// Line `name` of the board's chart `id` at the newest second alone, where the page chose no
    /// other. None where the charts draw that second themselves.
    pub(crate) fn files_board_now(&self, id: &str, name: &str) -> Option<&crate::data::Line> {
        let chart = self.files_chart_shown()?;
        if self.board_second_named() || chart.read_second.is_some() {
            return None;
        }
        if let Some(line) = self.files_between_line(id, name) {
            return Some(line);
        }
        let panels = chart.board_newest.as_ref()?;
        let panel = panels.iter().find(|panel| panel.id == id)?;
        panel.lines.iter().find(|line| line.name == name)
    }

    /// The status of the page at `now`. Only the files name its newest second, and the charts go
    /// on following it under a hover, so it is judged against the clock. A held page says it is
    /// paused, and a page of a recording the user opened says it is recorded.
    pub(crate) fn files_status_at(&self, now: SystemTime) -> String {
        if self.source() == SourceMode::Recorded {
            return "Recorded".into();
        }
        if self.request.second.is_some() {
            return "Paused".into();
        }
        // The first read ends in a moment.
        let chart = self.files_chart.as_ref();
        if chart.is_some_and(|chart| chart.last_read == LastRead::Pending) {
            return super::STATUS_LIVE.into();
        }
        let Some(anchor) = self.files_anchor() else {
            // A notice on the page says why a read failed.
            let failed = self.files_read_failed();
            return if failed {
                "No readings"
            } else {
                "No readings yet"
            }
            .into();
        };
        // The read that follows says whether the recording is late, a moment after the page is
        // back, and a word that flashes past meanwhile would read as a fault.
        let covered = self.files_chart.as_ref().is_some_and(|chart| chart.covered);
        if covered || self.displayed_pause() {
            return super::STATUS_LIVE.into();
        }
        super::status_at_newest(anchor.selected, now)
    }

    /// Whether the files drew `panel`, a chart of the page they draw.
    pub(crate) fn files_drew(&self, panel: &Panel) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.panels.iter().any(|drawn| drawn.id == panel.id))
    }

    /// The point of the charts the files drew that shows wall second `second`, the reading
    /// `name` names where they drew readings, and otherwise the newest whose reading or span
    /// holds it: none where none does, and none where the files drew no chart. It is a point of the
    /// charts with the readings past their window (`Panel::reached`).
    pub(crate) fn files_point_index(
        &self,
        second: u64,
        name: Option<ReadingName>,
    ) -> Option<usize> {
        let chart = self.files_chart_shown()?;
        files_point_index(chart.graphed(), &chart.reach_seconds, second, name)
    }

    /// Whether the charts the files drew read spans of more than a second, whose points an arrow
    /// step moves between rather than seconds.
    pub(crate) fn files_read_spans(&self) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.points.level() != Level::Second)
    }

    /// The wall seconds the readings of the second the page shows are means over: under the pointer
    /// those of its point, and where the recording has let go of the second itself the ten around
    /// it. None where they are one second's own.
    pub(crate) fn files_shown_span(&self) -> Option<std::ops::Range<u64>> {
        // While a gap is being read the tooltip still shows the previous point.
        // Its time must follow the same target as its values and peak.
        let target = self.reading_target()?;
        let chart = self.files_chart_shown()?;
        if chart.board_apart.is_some() && chart.read_second == Some(target.second) {
            return chart.readouts_span();
        }
        if self.preview.is_none() || !self.files_read_spans() || target.name().is_some() {
            return None;
        }
        let (points, shown) = (chart.graphed(), &chart.reach_seconds);
        let index = files_point_index(points, shown, target.second, None)?;
        files_point_seconds(points, shown, index)
    }

    /// The name of the reading the page shows, none where it shows a second's or a span's.
    pub(crate) fn files_shown_name(&self) -> Option<ReadingName> {
        let name = self.reading_target()?.name()?;
        self.files_shown_span().is_none().then_some(name)
    }

    /// Whether the open Data table lacks what only single seconds tell since the recording let go
    /// of them, so no shorter range finds it.
    pub(crate) fn files_highest_let_go(&self) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.highest_kept_from.is_some())
    }

    /// The window the charts show for `window`, which is wider where the recording keeps ten
    /// seconds together of one that holds no whole ten.
    pub(crate) fn files_window_kept(&self, window: TimeWindow) -> TimeWindow {
        let chart = self.files_chart_shown();
        if chart.is_none_or(|chart| chart.seconds_kept_from.is_none()) {
            return window;
        }
        let seconds = window.first..window.first + window.span;
        let shown = files_seconds_shown(Level::TenSeconds, &seconds);
        TimeWindow {
            first: shown.start,
            span: shown.end - shown.start,
        }
    }

    /// What is left over the range shown of the rows of single seconds the charts asked for, none
    /// where the recording let go of none of them.
    pub(crate) fn files_rows_kept(&self) -> Option<Kept> {
        let chart = self.files_chart_shown()?;
        let seconds = &chart.panels_seconds;
        let first = chart.graphed().let_go_until(seconds)?;
        Some(if first < seconds.end {
            Kept::Since(first)
        } else {
            Kept::Nothing
        })
    }

    /// The wall seconds what This Mac and its sensors read is the mean over, none where it is one
    /// second's own.
    pub(crate) fn readouts_span(&self) -> Option<std::ops::Range<u64>> {
        self.files_chart_shown()?.readouts_span()
    }

    /// The second an arrow step of `delta` points from wall second `shown` shows where the charts
    /// the files drew read spans: the same place in the span of the point `delta` points away,
    /// since each point stands for its whole span (GLOSSARY Point), and from a second no point
    /// shows, the nearest point on that side. Never past the newest second the files hold, and
    /// none where no point lies that way.
    pub(crate) fn files_span_step(&self, shown: u64, delta: i64) -> Option<u64> {
        let chart = self.files_chart_shown()?;
        let spans = |index| files_point_seconds(chart.graphed(), &chart.panels_seconds, index);
        let shown_index = files_point_index(chart.graphed(), &chart.panels_seconds, shown, None);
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
        let newest = self.files_newest_second().or(chart.starts_at)?;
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

    /// As much of the page's range, laid at `anchor`, as the recording can about fill since it
    /// began or went on after a pause.
    pub(crate) fn files_range_filled(&self, anchor: &Anchor) -> Range {
        self.files_chart.as_ref().map_or(self.range, |chart| {
            chart.range_filled(self.range, self.range_picked, anchor)
        })
    }

    /// The second the recording went on in `window`, none where it holds a reading of `window` from
    /// before the pause, or no pause.
    pub(crate) fn files_resumed_in(&self, window: &TimeWindow) -> Option<u64> {
        self.files_chart.as_ref()?.resumed_in(window)
    }

    /// What the clock the page's range ends at reads now, none before the page has files.
    pub(super) fn files_clock(&self) -> Option<SystemTime> {
        Some((self.files_chart.as_ref()?.window.clock)())
    }

    /// The wall seconds whose readings the page's charts hold, none before they have any.
    pub(super) fn files_reach(&self) -> std::ops::Range<u64> {
        self.files_chart_shown()
            .map_or(0..0, |chart| chart.reach_seconds.clone())
    }

    /// The seconds each reading of the page's charts stands for, one before they have any.
    pub(super) fn files_stride_seconds(&self) -> u64 {
        self.files_chart_shown()
            .map_or(1, |chart| chart.graphed().level().span_seconds())
    }

    /// Retention belongs to the recording even as a different page opens.
    pub(crate) fn files_reach_seconds(&self) -> Option<u64> {
        Some(self.files_chart.as_ref()?.reach_seconds())
    }

    /// The days the charts reach back where the recording keeps readings for longer, none where
    /// they reach all of it.
    pub(crate) fn files_reach_cut(&self) -> Option<usize> {
        let chart = self.files_chart.as_ref()?;
        let kept = chart.retention_seconds?;
        (kept > HISTORY_SECONDS_MAX).then_some(HISTORY_DAYS_MAX)
    }

    /// The charts the files drew for the dashboard shown, none where the files draw none. Charts of
    /// another dashboard are none too, since the page draws the new one before the files are read
    /// for it, and they wait for that read. So are charts whose last read failed, since it left
    /// them read in part.
    fn files_chart_shown(&self) -> Option<&FilesChart> {
        self.files_chart.as_ref().filter(|chart| {
            Arc::ptr_eq(&chart.graphs, self.board_graphs())
                && chart.last_read == LastRead::Succeeded
        })
    }

    /// Whether the files' last read for the page shown failed, so the page shows nothing it read
    /// and its status says why.
    pub(crate) fn files_read_failed(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.last_read == LastRead::Failed)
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
        files_point_seconds(chart.graphed(), &chart.panels_seconds, index)
    }

    /// Whether the files draw the page: in a window macOS shows, from the moment macOS reports it
    /// shown until it reports it hidden, and while no search covers the charts.
    fn files_chart_draws(&self) -> bool {
        self.files_chart.is_some() && self.presence.visible() && !self.inspecting_processes()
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
    /// What the whole Mac read of each line over the same seconds.
    whole: Arc<WholeRanged>,
    /// Their readings at the second the page shows, none where it shows the newest.
    second: Option<BoardTable>,
    /// The programs of the App that leads the chart the Simple page shows large.
    programs: BoardPrograms,
    /// Every process, where the table lists them.
    processes: BoardProcesses,
}

impl BoardTables {
    /// The App whose programs the page splits, none where it splits none.
    fn leader(&self) -> Option<&AppKeyed> {
        self.programs.range.as_ref()?.app.as_ref()
    }
}

/// The Apps one read of the charts gives.
struct AppsRead {
    drawn: Vec<OwnersDrawn>,
    /// The Apps the board lists.
    tables: BoardTables,
}

/// A board's charts at one second alone.
type BoardAlone = Option<Arc<Vec<Panel>>>;

/// The second a hover shows or else the one the page holds, with the reading of it a hold names.
struct Chosen {
    /// The second the page shows, none while it follows the newest second.
    second: Option<u64>,
    /// The reading of the held second the hold names, none where it names the second alone.
    name: Option<ReadingName>,
    by: ChosenBy,
}

/// What chose the second a page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChosenBy {
    /// The user's hold, or nothing, whose second reads as itself, under the pointer too.
    Hold,
    /// The pointer or the arrow keys, under which the page shows the point of the charts that
    /// stands for the second.
    Pointer,
}

impl Chosen {
    fn of(request: &Request, hover: Option<&Preview>, hold: Option<&Hold>) -> Self {
        let picked = hold.map(|hold| &hold.reading.target);
        let pointed = hover.map(|hover| &hover.target);
        let shown = pointed.or(picked);
        Self {
            second: shown.map_or(request.second, |target| Some(target.second)),
            name: shown.and_then(Target::name),
            by: if pointed.is_some() && pointed != picked {
                ChosenBy::Pointer
            } else {
                ChosenBy::Hold
            },
        }
    }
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

/// Whether the newest reading of a recording comes a moment after the clock's second, as while the
/// recorder runs, or lies further back, as in a recording that ended.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Landing {
    #[default]
    Goes,
    Ended,
}

impl Landing {
    /// That of a recording whose newest reading has the charts draw the wall seconds `drawn`, where
    /// `first_read` is the first second a read of the range that ends at the clock takes.
    fn of(drawn: &std::ops::Range<u64>, first_read: u64) -> Self {
        // One that trails the clock by more than a tick takes to land starts its range before.
        if drawn.start < first_read {
            Self::Ended
        } else {
            Self::Goes
        }
    }
}

/// The files the charts read, what they read of them and the charts they drew.
pub(super) struct FilesChart {
    controls: Option<PageControls>,
    pending: Option<Pending>,
    /// What the window keeps whichever recording it shows.
    window: FilesWindow,
    /// The charts of the last read, none before it.
    panels: Vec<Rc<Panel>>,
    page: Page,
    work: work::Queue,
    /// The page whose tab the pointer is over, none while it is over none.
    ahead: Option<work::Ahead>,
    /// What the page says between two seconds of the recorder.
    between: Between,
    /// Whether a tick of the window found Settings or the list of every process over the charts,
    /// and nothing was read for them since. Their newest second is then as old as that, whatever
    /// the recording goes on to hold.
    covered: bool,
    /// What the user asked for by the last frame, none before a read.
    asked: Option<work::Selection>,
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
    seconds: u64,
    level: Level,
    /// The clock's second from which the level is tried again, since the collector's summaries can
    /// make a range smaller to read.
    retried_from: u64,
}

/// How long a range that took more memory than a read may stays at a coarser level.
const TOO_FINE_SECONDS: u64 = 600;

/// How much of what a page shows a read takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Depth {
    Full,
    /// All of it, while the pointer drags a range.
    Dragged,
    /// What the eye takes in of the charts while the pointer drags them past.
    Glance,
}

/// Data that can cross the worker boundary. Panel handles and window controls stay local.
pub(super) struct Page {
    recording: PathBuf,
    /// Only the previous page's empty buffers can go to the worker. The
    /// published points must stay readable until a completed request replaces them.
    spare: Option<Box<Points>>,
    readers: Readers,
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
    /// The shorter spans the graphs pick from.
    finer: Finer,
    /// What the whole spans of `points` leave out of the range at its ends.
    ends: Vec<RangeEnd>,
    /// The plot width in points the last read read for.
    read_width: u32,
    /// The range and the level of a read that took more memory than one may, so the reads after
    /// it start at the next level.
    too_fine: Option<TooFine>,
    /// The seconds for which a board's charts serve as they are, none where each read draws them.
    rest: Option<BoardRest>,
    /// How much of what the page shows the last read took.
    depth: Depth,
    /// The charts the last read covered, including those ready to scroll into view.
    /// None where it read every chart of the page.
    read_shown: Option<BTreeSet<String>>,
    /// Only the open Data table needs exact readings behind owner means and cut spans.
    inspected: Option<String>,
    /// The second the page chose that the last read read for, the hovered second or else the
    /// held one, none where it followed the newest.
    read_second: Option<u64>,
    /// The reading of the chosen second the hover or hold named that the last read read for, none
    /// where it named the second alone.
    read_name: Option<ReadingName>,
    /// What chose `read_second`.
    read_by: ChosenBy,
    /// The second `summary` and the temperatures read, none where they follow the newest. It is
    /// `read_second` once the files were read for it, and until then the one before, since no span
    /// keeps what they read.
    readouts_second: Option<u64>,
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
    /// Whether readings still land, as far as the last read found.
    landing: Landing,
    /// The second the recording keeps the seconds of the charts' range from, where it let go of
    /// some that the charts would read, so they read spans of ten seconds. None where it kept all.
    seconds_kept_from: Option<u64>,
    /// The second the recording keeps single seconds from, where no shorter range finds what only
    /// they tell of the chart whose table the last read drew. None where one does.
    highest_kept_from: Option<u64>,
    /// The chosen second, or where the charts read spans the seconds of their newest point. Unused
    /// where the charts read seconds and no second is chosen, since `points` then hold them.
    seconds: Points,
    /// The dashboards share their App colors for this recording.
    app_colors: AppColors,
    /// Whom the board's graphs that ask for themselves draw apart.
    owners: BoardOwners,
    /// The processes under the rows opened in the table.
    opened: BoardOpened,
    /// The wall seconds the charts of the last read show, empty before it.
    panels_seconds: std::ops::Range<u64>,
    /// Those and the seconds past them the plots draw from.
    reach_seconds: std::ops::Range<u64>,
    /// The range the last read was asked for, none before it.
    laid: Option<Laid>,
    /// Where the recording began or went on, once a read found nothing at the beginning of the
    /// range it follows.
    resumed: Option<Resumed>,
    /// The second the range ends at while the recorder starts, none once it appended one.
    starts_at: Option<u64>,
    /// The newest reading where the charts were read at it and hold no other since the recording
    /// began or went on.
    alone_ns: Option<u64>,
    /// The second the user picked the range's length at, none where it came with the window.
    range_picked: Option<u64>,
    /// What the readouts read of the second the page chose or else the newest second the last read
    /// drew, keyed as the summary of a second keys them, none before the first read of the page.
    summary: Option<Value>,
    /// The Apps a board lists.
    board: BoardTables,
    /// What they used of each part over the range, by the graph of the part.
    apps_used: BTreeMap<&'static str, AppsUsed>,
    /// What the page splits further than into Apps, none on a page that splits nothing.
    programs_asked: Option<ProgramsAsked>,
    /// The App that led under each measure when the Apps were last ranked, which the next page the
    /// user turns to may split.
    led: BTreeMap<usize, AppKeyed>,
    /// What the board's table lists.
    table_listed: TableListed,
    /// Which temperature sensors the board lists.
    sensors_listed: SensorsListed,
    /// What each point of the charts says of its seconds.
    condense: Condense,
    /// What the board's keys read as now where its charts draw means of many seconds, none where
    /// a point is one second.
    board_newest: BoardAlone,
    /// What they read at the second the page chose, none where the page shows the point that stands
    /// for it.
    board_apart: BoardAlone,
    /// What it read of the second the user holds, none while they hold none.
    held: Option<Arc<BoardHeld>>,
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
    serial: Arc<std::sync::Mutex<()>>,
    /// The recording the window opened over, the live Mac's, which it draws again once it shows
    /// no recording the user opened: none where it opened over a saved recording alone.
    live: Option<PathBuf>,
    /// Whether the recorder has yet to append the first second the live recording goes on with.
    starting: bool,
    /// The clock whose second the range of each read ends at while the page follows the Mac.
    clock: Clock,
    /// What wakes the page when the files change, none before the app gives it.
    signal: Option<Signal>,
    /// Ends the list of every process a page reads after its charts, none where no read follows.
    list_owner: Option<std::sync::Weak<()>>,
    /// The width in points of the widest plot the page drew, by which the charts choose the spans
    /// they read, `PLOT_PIXELS` before a frame measured one.
    plot_points: u32,
    /// That of each page a frame drew, which the page has again when the user goes back to it, so
    /// it is read once.
    plot_points_by_route: BTreeMap<String, u32>,
    /// The charts in view the last time a frame drew any, by their ids.
    shown: Option<BTreeSet<String>>,
    timings: FilesTimings,
}

impl FilesWindow {
    /// The width in points of the widest plot of the page `route`, that of the page shown where no
    /// frame drew it yet.
    fn plot_points_of(&self, route: &str) -> u32 {
        let drawn = self.plot_points_by_route.get(route);
        drawn.copied().unwrap_or(self.plot_points)
    }

    /// Takes the width in `points` of the widest plot a frame drew of the page `route`.
    fn plot_drawn(&mut self, route: &str, points: u32) {
        self.plot_points = points;
        self.plot_points_by_route.insert(route.to_owned(), points);
    }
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

impl Page {
    fn shares_points(&self, other: &Self) -> bool {
        self.points.level() == Level::Second
            && other.points.level() == Level::Second
            && self.points.reads_as(&other.points)
            && self.shares_length(&other.panels_seconds)
    }

    /// Whether the charts drew as many seconds as `seconds` holds.
    fn shares_length(&self, seconds: &std::ops::Range<u64>) -> bool {
        self.panels_seconds.end - self.panels_seconds.start == seconds.end - seconds.start
    }

    fn take_spare(&mut self, level: Level, seconds: &std::ops::Range<u64>) -> Option<Box<Points>> {
        self.spare
            .take()
            .filter(|_| level == Level::Second && self.shares_length(seconds))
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

    /// A page of the same recording for the next read, which begins from what this one found and
    /// has read nothing itself.
    fn following(&self) -> Self {
        let mut next = Self::new(self.recording.clone());
        next.too_fine = self.too_fine;
        next.finer = self.finer.following();
        next.ends.clone_from(&self.ends);
        next.board_newest.clone_from(&self.board_newest);
        next.held.clone_from(&self.held);
        next.panels_seconds.clone_from(&self.panels_seconds);
        next.reach_seconds.clone_from(&self.reach_seconds);
        next.newest_wall_ns = self.newest_wall_ns;
        next.landing = self.landing;
        next.app_colors.clone_from(&self.app_colors);
        next.owners.clone_from(&self.owners);
        next.opened.clone_from(&self.opened);
        next.board.programs.clone_from(&self.board.programs);
        next.board.processes.clone_from(&self.board.processes);
        next.led.clone_from(&self.led);
        next.resumed = self.resumed;
        next.alone_ns = self.alone_ns;
        next
    }

    fn new(recording: PathBuf) -> Self {
        Self {
            recording,
            spare: None,
            readers: Readers::new(),
            graphs: Arc::clone(&shipped().graphs),
            placed: shipped().placed(),
            retention_seconds: None,
            kept_from: None,
            points: Arc::new(Points::new(&page_lines(&shipped().graphs, Shown::Every))),
            finer: Finer::default(),
            ends: Vec::new(),
            read_width: PLOT_PIXELS,
            too_fine: None,
            rest: None,
            depth: Depth::Full,
            read_shown: None,
            inspected: None,
            read_second: None,
            read_name: None,
            read_by: ChosenBy::Hold,
            readouts_second: None,
            read_since_hidden: false,
            range_readout: false,
            opening_wake: false,
            last_read: LastRead::Pending,
            newest_wall_ns: None,
            landing: Landing::default(),
            seconds_kept_from: None,
            highest_kept_from: None,
            app_colors: AppColors::default(),
            owners: BoardOwners::default(),
            opened: BoardOpened::default(),
            panels_seconds: 0..0,
            reach_seconds: 0..0,
            laid: None,
            resumed: None,
            starts_at: None,
            alone_ns: None,
            range_picked: None,
            seconds: Points::new(&readout_lines()),
            summary: None,
            board: BoardTables::default(),
            apps_used: BTreeMap::new(),
            programs_asked: None,
            led: BTreeMap::new(),
            table_listed: TableListed::default(),
            sensors_listed: SensorsListed::None,
            condense: Condense::default(),
            board_newest: None,
            board_apart: None,
            held: None,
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
                serial: Arc::default(),
                live: Some(page.recording.clone()),
                starting: false,
                clock: Box::new(SystemTime::now),
                signal: None,
                list_owner: None,
                plot_points: PLOT_PIXELS,
                plot_points_by_route: BTreeMap::new(),
                shown: None,
                timings: FilesTimings::new(),
            },
            panels: Vec::new(),
            work: work::Queue::default(),
            ahead: None,
            between: Between::default(),
            covered: false,
            asked: None,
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
        self.readers.discard_open_parts();
        self.ahead = None;
        let mut next = Self::new(recording);
        next.app_colors = self.app_colors.elsewhere();
        next.window.plot_points = self.window.plot_points;
        next.window.signal.clone_from(&self.window.signal);
        next.window.live.clone_from(&self.window.live);
        let now = (self.window.clock)();
        next.window.clock = Box::new(move || now);
        next
    }

    /// Reads the files of `recording` in place of those it read, keeping nothing read of them but
    /// each App's color, and all the window keeps.
    fn reopen(&mut self, recording: PathBuf) {
        let mut reopened = Self::new(recording);
        reopened.app_colors = self.app_colors.elsewhere();
        std::mem::swap(&mut reopened.window, &mut self.window);

        *self = reopened;
    }

    /// What a window the user closes keeps for the window opened again, which draws the charts
    /// from it at once and reads in its first frame only what a window macOS shows again reads,
    /// since the readers keep the files they decoded of its range. It keeps none of a range the
    /// user left, neither what wakes the closed page nor the watch that wakes it, and the window
    /// opened again gives the page its own.
    fn closed(mut self) -> Self {
        self.work = work::Queue::default();
        self.ahead = None;
        self.pending = None;
        self.window.signal = None;
        self.watch = None;
        self.read_since_hidden = false;
        let drawn = self.page.levels_drawn();
        self.page.readers.levels.keep(&drawn);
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
            self.readers.levels.files_revision(self.points.level()),
            self.readers.seconds.files_revision(),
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

    /// Reads the seconds of the files the charts show, `laid` as the page lays them, up to `now`,
    /// and draws them, reading only the lines the dashboard draws, with its readouts of what the
    /// page `chosen`. Whether the page changed.
    fn read(&mut self, laid: Laid, now: SystemTime, chosen: &Chosen) -> Result<bool, FilesError> {
        self.last_read = LastRead::Failed;
        self.read_for(chosen)?;
        let newest_wall_ns_before = self.newest_wall_ns;
        let now_second = since_epoch(now)?.as_secs();
        let (seconds, mut apps) = self.read_range_led(laid, now_second)?;
        self.board_opened_keep(apps.tables.range.as_mut());
        if self.depth == Depth::Glance {
            return self.glance_draw(laid, seconds, apps);
        }
        let end = self.readings_end(laid, now_second);
        apps.tables.processes = self.read_processes((&seconds, end))?;

        let finer = self.board_finer_read(&seconds, now_second, &apps.drawn)?;
        self.newest_alone_keep();
        let summary = Some(self.readouts());
        let mut drawn = finer.unwrap_or(apps.drawn);
        let panels_changed = self.draw_panels(&mut drawn, laid, seconds)?;
        let changed = panels_changed || self.board != apps.tables || self.summary != summary;
        self.summary = summary;
        self.board = apps.tables;
        self.board_read_ends(laid, now_second)?;
        self.drawn_time(newest_wall_ns_before);
        self.last_read = LastRead::Succeeded;
        Ok(changed)
    }

    /// The wall second the recording's readings end before, which the last read found where the
    /// charts follow the newest, and no later than the second the clock reads otherwise.
    fn readings_end(&self, laid: Laid, now_second: u64) -> u64 {
        match (laid, self.newest_wall_ns) {
            (Laid::Newest(Range::History | Range::Last(_)), Some(newest_wall_ns)) => {
                newest_wall_ns / NANOSECONDS_PER_SECOND + 1
            }
            _ => now_second,
        }
    }

    /// Has each of `panels` and what its plot draws past its range look as the page asks, and
    /// select the same second.
    fn draw_panels_look(&self, panels: &mut [Rc<Panel>]) {
        for panel in panels {
            let panel = Rc::make_mut(panel);
            panel.board.condense = self.condense;
            let Some(mut reached) = panel.reach.take() else {
                unreachable!("the page's charts reach past their range");
            };
            let whole = Arc::make_mut(&mut reached);
            whole.board.condense = self.condense;
            whole.selected_index = reached_selected(panel, whole);
            panel.reach = Some(reached);
        }
    }

    /// Draws the charts of the points read, over wall seconds `seconds`, with the charts by owner
    /// `apps`. Whether they changed. Charts that did not change stay the charts
    /// the page holds, since a plot draws again for a chart that is not the one it drew.
    fn draw_panels(
        &mut self,
        apps: &mut [OwnersDrawn],
        laid: Laid,
        seconds: std::ops::Range<u64>,
    ) -> Result<bool, FilesError> {
        let view = self.draw_panels_view(laid, &seconds);
        let edges = self.draw_panels_edges(apps, &view)?;
        let reach = self.reach_of(&seconds);
        let mut panels = page_panels(
            &self.graphs,
            self.graphed(),
            apps,
            (&seconds, Some(&reach)),
            self.read_charts(),
            (self.inspected.as_deref()).map(|id| (id, edges.as_slice(), &view)),
        )
        .map_err(FilesError::Chart)?;
        self.draw_panels_look(&mut panels);
        self.draw_panels_highest(apps, &mut panels, (&edges, &view, &seconds))
            .map_err(FilesError::Read)?;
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
        self.reach_seconds = reach;
        Ok(changed)
    }

    /// The wall seconds the plots of the charts over wall seconds `seconds` draw from. They stop
    /// at the newest second read, so no point stands for seconds still to come.
    fn reach_of(&self, seconds: &std::ops::Range<u64>) -> std::ops::Range<u64> {
        let margin = reach_margin(seconds.end - seconds.start);
        let newest_end = self
            .newest_wall_ns
            .map(|wall| wall / NANOSECONDS_PER_SECOND + 1);
        let end = newest_end.map_or(seconds.end, |end| end.min(seconds.end + margin));
        seconds.start.saturating_sub(margin)..end.max(seconds.end)
    }

    /// Puts the highest reading of each owner of the chart whose table is open. Over a range of an
    /// hour or less every second is read for them, and the spans of a longer one, or of one whose
    /// seconds the recording let go of, keep each owner's.
    fn draw_panels_highest(
        &mut self,
        apps: &[OwnersDrawn],
        panels: &mut [Rc<Panel>],
        (edges, view, seconds): (&[Points], &std::ops::Range<u64>, &std::ops::Range<u64>),
    ) -> Result<(), ReadError> {
        self.highest_kept_from = self.draw_panels_highest_kept_from(seconds)?;
        let inspected = self.page.inspected.as_deref();
        let chart = apps.iter().find(|chart| Some(chart.id()) == inspected);
        let panel = panels
            .iter_mut()
            .find(|panel| Some(&*panel.id) == inspected);
        let (Some(chart), Some(panel)) = (chart, panel) else {
            return Ok(());
        };
        let panel = Rc::make_mut(panel);
        let long = seconds.end - seconds.start > crate::time_range::LOADED_SECONDS;
        let spans = self.points.level() > Level::Second;
        if spans && (long || self.seconds_kept_from.is_some()) {
            return chart.put_highs(panel, &self.points, (edges, view));
        }

        let page = &mut self.page;
        let mut lookup = chart.peak_request(&page.points);
        if let Some(exact) = &mut lookup {
            let reader = page.readers.seconds.get();
            reader.read_at(&page.recording, seconds.clone(), Level::Second, exact)?;
            // The charts draw ten seconds a point over the longer of these ranges, so no read
            // before this one asked for their seconds.
            let let_go = exact.let_go_until(seconds);
            if let_go.is_some() {
                self.highest_kept_from = let_go;
                return chart.put_highs(panel, &self.points, (edges, view));
            }
        }
        chart.put_peaks(panel, &page.points, lookup.as_ref(), seconds)
    }

    /// The second the recording keeps single seconds from, where no zoom into wall seconds
    /// `seconds` finds what only they tell of the chart whose table is open: it let go of some of a
    /// range it would read whole, or of all of a longer one.
    fn draw_panels_highest_kept_from(
        &mut self,
        seconds: &std::ops::Range<u64>,
    ) -> Result<Option<u64>, ReadError> {
        let page = &mut self.page;
        if page.seconds_kept_from.is_some() {
            return Ok(page.seconds_kept_from);
        }
        if page.inspected.is_none() || page.points.level() == Level::Second {
            return Ok(None);
        }

        // The oldest go first, so where the last second has gone they all have.
        let last = seconds.end - 1..seconds.end;
        let mut points = Points::new(&[]);
        let reader = page.readers.seconds.get();
        reader.read_seconds(&page.recording, last.clone(), &mut points)?;
        Ok(points.let_go_until(&last))
    }

    /// The wall seconds of the charts over wall seconds `seconds` that the page shows, `laid` as it
    /// lays them. A short chart can draw through the end of the newest tick's span, and its table
    /// can hold only the seconds in view.
    fn draw_panels_view(&self, laid: Laid, seconds: &std::ops::Range<u64>) -> std::ops::Range<u64> {
        match (laid, self.newest_wall_ns) {
            (Laid::Newest(range), Some(wall)) => {
                let seconds = self.range_seconds(range, wall / NANOSECONDS_PER_SECOND);
                files_seconds_shown(self.points.level(), &seconds)
            }
            _ => seconds.clone(),
        }
    }

    /// The readings of the chart whose table is open in the wall seconds of `view` that no whole
    /// span of the page's points covers, those of the Mac's lines and of the owners the chart among
    /// `apps` draws, or the ten-second spans that hold them where the recording let go of the
    /// seconds. None where the points are seconds.
    fn draw_panels_edges(
        &mut self,
        apps: &[OwnersDrawn],
        view: &std::ops::Range<u64>,
    ) -> Result<Vec<Points>, FilesError> {
        let Some(id) = self.inspected.as_ref() else {
            return Ok(Vec::new());
        };
        if self.points.level() == Level::Second {
            return Ok(Vec::new());
        }

        // The owners are ranked over the page's own spans, which can be longer than those the
        // charts draw.
        let whole = files_whole_spans(&self.points, view);
        let leading = view.start..whole.start.min(view.end);
        let trailing = whole.end..view.end;
        let lines = page_lines(&self.graphs, Shown::Drawn(&BTreeSet::from([id.clone()])));
        let chart = apps.iter().find(|chart| chart.id() == id);
        let mut edges = Vec::new();
        let page = &mut self.page;
        for edge in [leading, trailing] {
            if edge.is_empty() || (lines.is_empty() && chart.is_none()) {
                continue;
            }
            let mut exact =
                chart.map_or_else(|| Points::new(&lines), |chart| chart.request(&lines));
            let reader = page.readers.seconds.get();
            reader
                .read_seconds(&page.recording, edge.clone(), &mut exact)
                .map_err(FilesError::Read)?;
            if exact.let_go_until(&edge).is_some() {
                let spans = files_spans_over(Level::TenSeconds, &edge);
                reader
                    .read_at(&page.recording, spans, Level::TenSeconds, &mut exact)
                    .map_err(FilesError::Read)?;
            }
            edges.push(exact);
        }

        Ok(edges)
    }

    /// Keep the requested charts, selection and plot width even if reading retention fails,
    /// so the frame that shows the failure waits for the next tick.
    fn read_for(&mut self, chosen: &Chosen) -> Result<(), FilesError> {
        let shown = self.window.shown.clone();
        self.read_shown = shown;
        self.read_width = self.window.plot_points;
        self.read_second = chosen.second;
        self.read_name = chosen.name;
        self.read_by = chosen.by;
        if self.depth != Depth::Glance {
            self.readouts_second = chosen.second;
        }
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

    /// Reads the files of the charts' seconds as `read_range_files` does, and gives the wall
    /// seconds the charts show for them.
    fn read_range(
        &mut self,
        laid: Laid,
        now_second: u64,
        leader: Option<&AppKeyed>,
    ) -> Result<std::ops::Range<u64>, FilesError> {
        let seconds = self.read_range_files(laid, now_second, leader)?;
        Ok(files_seconds_shown(self.points.level(), &seconds))
    }

    /// Reads the files of the charts' seconds, `laid` as the page lays them, up to `now_second`,
    /// and the programs of the App `leader`, and gives the charts' wall seconds: those the hold
    /// keeps, or the range's, which end at the newest second the files hold. A range is read again
    /// where its readings tell that the recording fills less of it, which one more read can refine
    /// where the first read spans.
    fn read_range_files(
        &mut self,
        laid: Laid,
        now_second: u64,
        leader: Option<&AppKeyed>,
    ) -> Result<std::ops::Range<u64>, FilesError> {
        let range = match laid {
            Laid::Held(TimeWindow { first, span }) => {
                let seconds = first..first + span;
                self.read_files(&seconds, now_second, leader)?;
                return Ok(seconds);
            }
            Laid::Newest(range) => range,
        };

        let mut drawn = self.read_range_followed(range, now_second, leader)?;
        for _ in 0..2 {
            if !self.resumed_follow(range, &drawn)? {
                break;
            }
            drawn = self.read_range_followed(range, now_second, leader)?;
        }
        Ok(drawn)
    }

    /// Reads the files of `range`, which ends at the newest second they hold, up to `now_second`.
    /// While the recorder starts it ends at the clock, as it will once that has appended a second,
    /// and no second is the newest, since an older one would read as the Mac's now.
    fn read_range_followed(
        &mut self,
        range: Range,
        now_second: u64,
        leader: Option<&AppKeyed>,
    ) -> Result<std::ops::Range<u64>, FilesError> {
        self.page.starts_at = self.recorder_starts_at(now_second)?;
        if let Some(last) = self.starts_at {
            let drawn = self.range_seconds(range, last);
            self.read_files(&drawn, now_second, leader)?;
            self.newest_wall_ns = None;
            self.page.resumed_facts(last)?;
            return Ok(drawn);
        }

        let clock = self.range_seconds(range, now_second);
        // The first read, or one after the charts showed seconds of the range that ends at the
        // clock, finds the newest reading there. Where they showed older seconds, as in a
        // recording opened long after it stopped, a read of that range would find nothing and
        // leave the charts' files to be read again, so the read finds the newest reading first.
        // So does each read after one that found the recording ended, which would read twice too.
        let shown_before = self.panels_seconds.end <= clock.start;
        let ended = self.landing == Landing::Ended;
        if !ended && (self.panels_seconds.is_empty() || !shown_before) {
            let first_read = self.read_files(&clock, now_second, leader)?;
            if let Some(last) = self.range_last(&clock) {
                let drawn = self.range_seconds(range, last);
                self.page.landing = Landing::of(&drawn, first_read);
                if self.landing == Landing::Ended {
                    self.read_files(&drawn, now_second, leader)?;
                }
                return Ok(drawn);
            }
        }

        let newest = self
            .page
            .readers
            .seconds
            .get()
            .newest_second(&self.page.recording, now_second + 1)
            .map_err(FilesError::Read)?;
        let drawn =
            newest.map_or_else(|| clock.clone(), |newest| self.range_seconds(range, newest));
        self.page.landing = Landing::of(&drawn, trailed_first(&clock));
        self.read_files(&drawn, now_second, leader)?;
        // The charts end at a whole span, whichever read found the newest reading.
        let last = self.range_last(&drawn).max(newest);
        Ok(last.map_or(drawn, |last| self.range_seconds(range, last)))
    }

    /// Reads the charts' range as `read_range` does, and the Apps the board ranks, with the
    /// programs of the App that led when it was last read. Only the ranking tells which App leads
    /// now, so where another took the lead it reads the range once more, with that App's programs.
    fn read_range_led(
        &mut self,
        laid: Laid,
        now_second: u64,
    ) -> Result<(std::ops::Range<u64>, AppsRead), FilesError> {
        let led = self.programs_app();
        self.board_owners_begin(laid, now_second);
        self.board_opened_begin(laid, now_second);
        let mut seconds = self.read_range(laid, now_second, led.as_ref())?;
        let shown = self.range_paced(laid, seconds.clone());
        if self.board_owners_follow(&shown)? {
            seconds = self.read_range(laid, now_second, led.as_ref())?;
        }
        let shown = self.range_paced(laid, seconds.clone());
        let mut read = self.read_board(&shown).map_err(FilesError::Read)?;
        let leader = read.tables.leader();
        if leader.is_some() && leader != led.as_ref() {
            let leader = leader.cloned();
            seconds = self.read_range(laid, now_second, leader.as_ref())?;
            let shown = self.range_paced(laid, seconds.clone());
            read = self.read_board(&shown).map_err(FilesError::Read)?;
        }
        Ok((seconds, read))
    }

    fn read_board(&mut self, range: &PacedRange) -> Result<AppsRead, ReadError> {
        let shown = &range.seconds;
        let point_seconds = self.board_layer_seconds(shown);
        let page = &mut self.page;
        page.range_ends_read(shown)?;
        let visible = page.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn);
        let first = shown.start - reach_margin(shown.end - shown.start).min(shown.start);
        let ends = range_ends((&page.points, page.newest_wall_ns), shown, &page.ends);
        let read = RangeRead {
            points: &page.points,
            shown,
            ends: &ends,
        };
        let ranks = board_ranked(read, first, (&page.graphs, point_seconds))?;
        let leaders = BoardLeaders {
            ranks: ranks.as_ref(),
            range,
            point_seconds,
            room: StackRoom::WINDOW,
            asked: &page.owners.asked,
        };
        let drawn = page
            .app_colors
            .board_apps(&page.graphs, &page.points, leaders, visible)?;
        let ranks = ranks.map(|shown| shown.range);
        let mut tables = page.tables_of(ranks.as_ref(), read)?;
        if let Some(ranks) = &ranks {
            page.led = ranks.leaders();
        }
        if page.depth != Depth::Glance {
            tables.second = page.read_board_second()?;
            tables.programs.second = page.programs_second()?;
        }
        Ok(AppsRead { drawn, tables })
    }

    /// What the board lists of its Apps over the wall seconds `shown` the points were just read
    /// for, without what the graphs draw of them.
    fn read_board_tables(
        &mut self,
        shown: &std::ops::Range<u64>,
    ) -> Result<BoardTables, ReadError> {
        let page = &mut self.page;
        page.range_ends_read(shown)?;
        let ends = range_ends((&page.points, page.newest_wall_ns), shown, &page.ends);
        let read = RangeRead {
            points: &page.points,
            shown,
            ends: &ends,
        };
        let ranks = BoardRanks::over(read)?;
        let tables = page.tables_of(ranks.as_ref(), read)?;
        if let Some(ranks) = &ranks {
            page.led = ranks.leaders();
        }
        Ok(tables)
    }

    fn range_points(&self, level: Level, leader: Option<&AppKeyed>) -> Points {
        let seconds = level == Level::Second;
        let program_measures = self.programs_measures();
        let app_measures = app_measures(&self.graphs);
        points_of(PointsAsked {
            lines: &self.range_lines(level),
            temperatures: seconds && self.temperatures_asked(),
            app_measures: &app_measures,
            programs: leader
                .filter(|_| !program_measures.is_empty())
                .map(|app| (app, program_measures.as_slice())),
            questions: self.board_questions_begun(level),
        })
    }

    /// Reads the files of the charts' range `seconds` up to `now_second` at the level the range
    /// and the plot give, and the seconds the readouts read: in the charts' read where it reads
    /// seconds, so the page opens each file once, and apart where it reads spans. Where the
    /// seconds hold more readings than a chart paints, or the recording has let go of some, the
    /// charts read the spans of ten seconds. The first second read of the charts' range.
    fn read_files(
        &mut self,
        seconds: &std::ops::Range<u64>,
        now_second: u64,
        leader: Option<&AppKeyed>,
    ) -> Result<u64, FilesError> {
        let chosen = self.read_second.map(|second| second..second + 1);
        if let Some(watch) = &mut self.page.watch {
            watch.follow_days(&self.page.recording, reached(seconds, now_second), chosen);
        }
        let (mut level, mut first) = self.read_files_fitting(seconds, now_second, leader)?;
        if self.depth == Depth::Glance {
            return Ok(first);
        }
        // Each reading of a second is a point, and runs whose clocks overlap, as after the Mac's
        // clock was set back, read a second more than once, so an hour of seconds can hold more
        // points than a chart paints. A span merges every run that read it, so the spans of ten
        // seconds fit whenever the requested seconds themselves would have fit. They are also what
        // is left of the seconds a recording kept for its first day.
        let points = &self.page.points;
        let dense = points.count() > crate::data::LIVE_SAMPLE_LIMIT;
        let let_go = points.let_go_until(seconds);
        self.page.seconds_kept_from = let_go.filter(|_| level == Level::Second);
        if level == Level::Second && (dense || let_go.is_some()) {
            level = Level::TenSeconds;
            let seconds = files_seconds_shown(level, seconds);
            first = self.read_files_at(level, (&seconds, now_second), leader)?;
        }
        // A point of a span names no reading within it, so where the charts read spans, the newest
        // reading is read from the seconds of their newest point, under a hover or a hold too.
        self.newest_wall_ns = if level == Level::Second {
            newest_reading_wall_ns(&self.page.points)
        } else {
            self.read_newest_seconds(now_second)?
        };
        if let Some(chosen) = self.read_second {
            self.read_chosen_second(chosen)?;
        }
        Ok(first)
    }

    /// The level the page's range of `seconds` reads at the width drawn, past one that took more
    /// memory than a read may.
    fn range_level(&self, seconds: u64, now_second: u64) -> Level {
        let mut level = board_level(seconds, self.read_width, Condense::Average);
        if self.depth == Depth::Glance {
            level = Page::glance_level(level);
        }
        let too_fine = self
            .too_fine
            .filter(|read| read.seconds <= seconds && now_second < read.retried_from);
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
        leader: Option<&AppKeyed>,
    ) -> Result<(Level, u64), FilesError> {
        let length = seconds.end - seconds.start;
        let mut level = self.range_level(length, now_second);
        for _ in Level::ALL {
            let refused = match self.read_files_at(level, (seconds, now_second), leader) {
                Ok(first) => return Ok((level, first)),
                Err(error) => error,
            };
            let too_large = FilesError::Read(board_owners::TOO_LARGE);
            let Some(next) = coarser(level).filter(|_| refused == too_large) else {
                return Err(refused);
            };
            self.page.too_fine = Some(TooFine {
                seconds: length,
                level,
                retried_from: now_second + TOO_FINE_SECONDS,
            });
            level = next;
        }
        unreachable!("no level is coarser than the last");
    }

    /// Reads the files of the charts' range `seconds` at `level`, with the seconds the readouts
    /// read where the level reads seconds. The read takes in the second before the range too,
    /// where the range that ends at the newest reading begins while it trails the clock, and what
    /// the plots draw past both ends of the range up to `now_second`. It takes the programs of the
    /// App `leader` too. The first second read of the charts' range.
    fn read_files_at(
        &mut self,
        level: Level,
        (seconds, now_second): (&std::ops::Range<u64>, u64),
        leader: Option<&AppKeyed>,
    ) -> Result<u64, FilesError> {
        let wanted = self.range_points(level, leader);
        let page = &mut self.page;
        page.prepare_points(level, seconds, wanted);
        let Some(points) = Arc::get_mut(&mut page.points) else {
            unreachable!("only this page holds the points it prepared");
        };
        page.readers
            .levels
            .get(level)
            .read_at(&page.recording, reached(seconds, now_second), level, points)
            .map_err(FilesError::Read)?;
        Ok(trailed_first(seconds))
    }

    /// Reads the seconds of the charts' newest point up to `now_second`, where the charts read
    /// spans, as the readouts read them, and gives when the tick took the newest of their
    /// readings, none where they hold none. A point that spans ten minutes or an hour has its
    /// newest second in its newest minute unless the run stopped, so they read that minute, and
    /// the whole span only where the minute holds no reading. When the readouts show another
    /// second, this asks only when the newest was taken.
    fn read_newest_seconds(&mut self, now_second: u64) -> Result<Option<u64>, FilesError> {
        let (Some(newest), Some(end)) = (
            self.page.points.count().checked_sub(1),
            newest_end(&self.page.points),
        ) else {
            // The charts drew no point, so the readouts read none.
            self.page.seconds = self.seconds_wanted(true);
            return Ok(None);
        };

        let first = self.page.points.wall_second(newest);
        let seconds = first..end.min(now_second + 1);
        if self.read_second.is_none() {
            return self.read_newest_within(seconds);
        }
        let page = &mut self.page;
        let reader = page.readers.newest.get();
        read_newest(reader, &page.recording, &seconds, &mut Points::new(&[]))
            .map_err(FilesError::Read)
    }

    /// Reads the newest reading of `seconds` as the readouts read it, as `read_newest` finds it.
    fn read_newest_within(
        &mut self,
        seconds: std::ops::Range<u64>,
    ) -> Result<Option<u64>, FilesError> {
        let wanted = self.seconds_wanted(true);
        let page = &mut self.page;
        points_holding(&mut page.seconds, wanted);
        // A reader keeps the minute it decoded last, which is the chosen second's in the other.
        let reader = if page.read_second.is_some() {
            page.readers.newest.get()
        } else {
            page.readers.seconds.get()
        };
        read_newest(reader, &page.recording, &seconds, &mut page.seconds).map_err(FilesError::Read)
    }

    /// Reads the chosen second `chosen` as the readouts read it, as `read_second_or_span` does.
    fn read_chosen_second(&mut self, chosen: u64) -> Result<(), FilesError> {
        let wanted = self.seconds_wanted(!self.points_hold(Some(chosen)));
        let page = &mut self.page;
        points_holding(&mut page.seconds, wanted);

        let named = (chosen, page.read_name);
        let reader = page.readers.seconds.get();
        read_second_or_span(reader, &page.recording, named, &mut page.seconds)
            .map_err(FilesError::Read)
    }

    /// Points that hold what the readouts read of the seconds, and what the charts' lines read of
    /// them where the charts' own points do not hold it, as `charts` says.
    fn seconds_wanted(&self, charts: bool) -> Points {
        let mut lines = self.seconds_lines_read();
        if charts {
            lines_join(&mut lines, self.points.lines().to_vec());
        }
        let app_measures = app_measures(&self.graphs);
        points_of(PointsAsked {
            lines: &lines,
            temperatures: self.temperatures_asked(),
            app_measures: &app_measures,
            programs: None,
            questions: if charts {
                self.board_questions(self.points.level())
            } else {
                Vec::new()
            },
        })
    }

    /// The lines the readouts read, those of This Mac and of the facts under the graphs.
    fn seconds_lines_read(&self) -> Vec<Line> {
        let mut lines = readout_lines();
        lines_join(&mut lines, self.graphs.fact_lines().collect());
        lines
    }
}

/// The second before a range, where the range that ends at the newest reading begins while it
/// trails the clock.
fn trailed_first(seconds: &std::ops::Range<u64>) -> u64 {
    seconds.start.saturating_sub(NEWEST_TRAIL_SECONDS)
}

/// The wall seconds a read of a range takes up to `now_second`, with those its plots draw past
/// both of its ends.
fn reached(seconds: &std::ops::Range<u64>, now_second: u64) -> std::ops::Range<u64> {
    let margin = reach_margin(seconds.end - seconds.start);
    let end = (seconds.end + margin).min(now_second + 1);
    trailed_first(seconds).saturating_sub(margin)..end.max(seconds.end)
}

/// The narrowest plot whose margins hold all it shows past its range, in points.
const REACH_PLOT_POINTS_MIN: u32 = 120;

/// How many seconds past each end of a range of `seconds` its plots draw from. What a plot shows
/// trails the newest second by up to a point of its line and a few seconds, and its line comes in
/// from two whole points before the first it shows.
fn reach_margin(seconds: u64) -> u64 {
    5 * crate::charts::board_span_seconds(seconds.max(1), REACH_PLOT_POINTS_MIN) + 3
}

/// The point of `reached` that shows the second `panel` selects.
fn reached_selected(panel: &Panel, reached: &Panel) -> Option<usize> {
    let second = panel.second_at(panel.selected_index?)?;
    let count = reached.positions.as_ref()?.len();
    (0..count)
        .rev()
        .find(|&index| reached.second_at(index).is_some_and(|read| read <= second))
}

impl Page {
    /// Whether a watch follows the files, so its wake reads them as they change.
    fn watch_follows(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.failure().is_none())
    }

    /// The seconds the readouts read: the charts' points where those hold the second shown, and
    /// otherwise the seconds read apart from them. A read of a chosen second takes it apart, and
    /// the charts' points answer for it only as the pointer moves over them.
    fn seconds_points(&self) -> &Points {
        let drawn = self.read_second.is_none() || self.range_readout;
        if drawn && self.points_hold(self.read_second) {
            return &self.points;
        }
        &self.seconds
    }

    /// Whether the charts' own points answer for `chosen`, or for the newest second where it is
    /// none. Spans answer for no second, and the seconds of charts that rest for none past them.
    fn points_hold(&self, chosen: Option<u64>) -> bool {
        if self.points.level() != Level::Second {
            return false;
        }
        let drawn = newest_reading_wall_ns(&self.points);
        let past = |second| drawn.is_none_or(|drawn| second > drawn / NANOSECONDS_PER_SECOND);
        self.newest_wall_ns <= drawn || !chosen.is_none_or(past)
    }

    /// Whether the page shows what each temperature sensor read.
    fn temperatures_asked(&self) -> bool {
        self.sensors_listed == SensorsListed::Every
    }

    fn temperatures(&self) -> Option<&Temperatures> {
        if !self.temperatures_asked() || self.last_read != LastRead::Succeeded {
            return None;
        }

        let seconds = self.seconds_points();
        let shown = shown_of(seconds, self.readouts_second, self.read_name)?;
        seconds.temperatures(shown)
    }

    fn repeated_second(&self, second: u64) -> bool {
        let Some(last) = shown_of(&self.points, Some(second), None) else {
            return false;
        };
        last > 0 && self.points.wall_second(last - 1) == second
    }

    /// The wall seconds of the point that stands for the second the user points at: none where a
    /// point is one second, where no point stands for it and where the user holds it.
    fn pointed_span(&self) -> Option<std::ops::Range<u64>> {
        if self.read_by != ChosenBy::Pointer
            || self.read_name.is_some()
            || self.points.level() == Level::Second
        {
            return None;
        }
        let shown = &self.reach_seconds;
        let index = files_point_index(&self.points, shown, self.read_second?, None)?;
        files_point_seconds(&self.points, shown, index)
    }

    /// The wall seconds the readings of the second last read are means over, where the recording
    /// has let go of the second itself: none where they are its own.
    fn readouts_span(&self) -> Option<std::ops::Range<u64>> {
        let seconds = self.seconds_points();
        if seconds.level() == Level::Second {
            return None;
        }
        let index = shown_of(seconds, self.readouts_second, None)?;
        Some(point_seconds(seconds, index))
    }

    /// Shows what the user points at from the points the charts draw, so the page keeps up with
    /// the pointer over any range. A read once the pointer rests completes it. False where the
    /// points cannot answer.
    fn select_in_range(&mut self, chosen: &Chosen) -> bool {
        if self.points.level() == Level::Second {
            self.select_reading(chosen)
        } else {
            self.select_span(chosen)
        }
    }

    /// Selects the point that stands for the second pointed at. This Mac's facts and its sensors
    /// stay at the second last read, and say so, since no span keeps them.
    fn select_span(&mut self, chosen: &Chosen) -> bool {
        let Some(second) = chosen.second else {
            return false;
        };
        if chosen.by != ChosenBy::Pointer
            || chosen.name.is_some()
            || !self.read_since_hidden
            || self.opening_wake
            || self.last_read != LastRead::Succeeded
            || (self.read_second, self.read_by) == (chosen.second, chosen.by)
            || files_point_index(&self.points, &self.reach_seconds, second, None).is_none()
        {
            return false;
        }
        let before = self.pointed_span();
        self.read_second = chosen.second;
        self.read_name = None;
        self.read_by = ChosenBy::Pointer;
        self.range_readout = true;
        self.board_apart = None;
        if let Some(mut summary) = self.summary.take() {
            self.facts_put_span(&mut summary);
            self.summary = Some(summary);
        }
        if before == self.pointed_span()
            && let Some(table) = &mut self.board.second
        {
            // The pointer moved within the point, whose means the table holds.
            table.second = chosen.second;
            return true;
        }
        let Ok(table) = self.read_board_second() else {
            return false;
        };
        self.board.second = table;
        true
    }

    /// Second-resolution plots already carry the readouts for every tick.
    /// Resolve a preview against those same rows, including a real gap.
    fn select_reading(&mut self, chosen: &Chosen) -> bool {
        if !self.read_since_hidden
            || self.opening_wake
            || self.last_read != LastRead::Succeeded
            || self.points.level() != Level::Second
            || !self.points_hold(chosen.second)
            // An owner point can pool several ticks. The worker must separate them.
            || chosen.name.is_some_and(|name| self.repeated_second(name.wall_second))
            || (self.read_second, self.read_name, self.read_by)
                == (chosen.second, chosen.name, chosen.by)
            // The list of every process at a second takes a read of its own.
            || (chosen.by == ChosenBy::Hold && self.table_listed.list == TableList::Processes)
            || chosen
                .second
                .is_some_and(|second| !self.reach_seconds.contains(&second))
        {
            return false;
        }
        let name = shown_name(&self.points, chosen.second, chosen.name);
        if name.is_some_and(|reading| !self.points.facts_apply_to(&reading)) {
            return false;
        }
        self.read_second = chosen.second;
        self.read_name = chosen.name;
        self.read_by = chosen.by;
        self.readouts_second = chosen.second;
        self.range_readout = true;
        self.summary = Some(self.readouts());
        let Ok(table) = self.read_board_second() else {
            return false;
        };
        self.board.second = table;
        self.board_held_keep();
        true
    }

    /// What the board lists over the range of `read`, whose Apps `ranks` ranks, none where the read
    /// took no Apps.
    fn tables_of(
        &self,
        ranks: Option<&BoardRanks>,
        read: RangeRead<'_>,
    ) -> Result<BoardTables, ReadError> {
        let mut tables = BoardTables {
            whole: Arc::new(read.whole()),
            ..BoardTables::default()
        };
        if let Some(ranks) = ranks {
            tables.programs.range = self.programs_over(ranks, read)?;
            let listed = &self.table_listed;
            tables.range = Some(self.app_colors.board_table(ranks, read, listed)?);
        }
        Ok(tables)
    }

    /// The Apps a board lists at the second the page shows, or their means over the point that
    /// stands for it where the user points at it, none where the page shows the newest. The charts
    /// gave the Apps their colors, so this follows them.
    fn read_board_second(&self) -> Result<Option<BoardTable>, ReadError> {
        let Some(second) = self.read_second else {
            return Ok(None);
        };
        if let Some(span) = self.pointed_span() {
            return self
                .app_colors
                .board_table_span(&self.points, (second, &span), &self.table_listed)
                .map(Some);
        }
        if let Some(span) = self.readouts_span() {
            return self
                .app_colors
                .board_table_span(self.seconds_points(), (second, &span), &self.table_listed)
                .map(Some);
        }
        // A read of a second apart asks nothing the charts' read of seconds holds already.
        let asked = if self.points_hold(self.read_second) {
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

impl Page {
    /// What the readouts read of the newest second they read, the chosen second or else the newest
    /// the charts drew, keyed as the summary of a second keys them. Where they read no second, each
    /// line reads the highest the charts' spans keep of the reading the page named, and every other
    /// reading is none. The chip's levels are then those the charts name, since a second with no
    /// reading has no Mac of its own.
    fn readouts(&self) -> Value {
        let seconds = self.seconds_points();
        let Some(shown) = shown_of(seconds, self.read_second, self.read_name) else {
            let mut summary =
                readout_summary_of(self.points.facts(), |line| self.readouts_named_high(line));
            self.facts_put(&mut summary, |line| self.readouts_named_high(line));
            return summary;
        };

        let mut summary = readout_summary(seconds, shown);
        self.facts_put(&mut summary, |line| point_value(seconds, shown, line));
        self.facts_put_span(&mut summary);
        summary
    }

    /// Puts the means over the point the user points at in the rows under a board's graphs, as
    /// the graphs over them read, where they show a span.
    fn facts_put_span(&self, summary: &mut Value) {
        let points = self.graphed();
        let pointed = self.pointed_span().and(self.read_second);
        let index =
            pointed.and_then(|second| files_point_index(points, &self.reach_seconds, second, None));
        if let Some(index) = index {
            self.facts_put(summary, |line| point_value(points, index, line));
        }
    }

    /// Puts what the rows under a board's graphs say in `summary`, in the order of each graph's
    /// facts under its id.
    fn facts_put(&self, summary: &mut Value, value: impl Fn(Line) -> Option<f64>) {
        for graph in self.graphs.iter() {
            let facts = graph.facts.iter().map(|fact| value(fact.reading.line));
            summary["facts"][&graph.id] = facts.collect();
        }
    }

    /// The highest of `line` a span of the charts keeps where that highest is the reading the
    /// page named, none where no span keeps it. A span keeps its highest after retention deletes
    /// the minute file of the reading's second, since a span's hour outlives its minutes.
    fn readouts_named_high(&self, line: Line) -> Option<f64> {
        let name = self.read_name?;
        let points = self.graphed();
        if points.lines().contains(&line) {
            (0..points.count())
                .filter_map(|index| points.high(index, line))
                .find(|high| high.name == name)
                .map(|high| high.value)
        } else {
            None
        }
    }
}

impl FilesChart {
    /// The lines a read of the charts at `level` takes. The minute cache matches both the lines and
    /// the order of the App measures, so a read of seconds takes those of every graph, which stay
    /// as the page scrolls. Summaries read only the visible charts.
    fn range_lines(&self, level: Level) -> Vec<Line> {
        if level != Level::Second {
            let mut lines = page_lines(&self.graphs, self.read_charts());
            lines_join(&mut lines, self.graphs.fact_lines().collect());
            return lines;
        }
        let mut lines = page_lines(&self.graphs, Shown::Every);
        lines_join(&mut lines, self.seconds_lines_read());
        lines
    }

    /// The charts the last read read for.
    fn read_charts(&self) -> Shown<'_> {
        self.read_shown.as_ref().map_or(Shown::Every, Shown::Drawn)
    }

    /// Whether the last read read for every chart and the plot width the last frame drew, and for
    /// what the page `chosen`. A read for more charts than the frame drew serves it, since each
    /// chart it drew holds its readings, and so does one for every chart of the frame's page.
    fn read_for_frame(&self, chosen: &Chosen) -> bool {
        self.read_for_layout() && self.read_for_selection(chosen)
    }

    /// Whether the last read read for every chart the last frame drew, at the width it drew them.
    fn read_for_layout(&self) -> bool {
        let charts_read = match &self.window.shown {
            Some(drawn) => self.read_for_charts(drawn),
            None => self.read_shown.as_ref().is_none_or(BTreeSet::is_empty),
        };
        charts_read && self.read_for_width(self.window.plot_points)
    }

    /// Whether a read for a widest plot of `points_wide` points would find what the last one did.
    /// The width tells a read nothing but how many seconds each point of that plot stands for.
    fn read_for_width(&self, points_wide: u32) -> bool {
        let length = self.panels_seconds.end - self.panels_seconds.start;
        let span = |points_wide| crate::charts::board_span_seconds(length, points_wide);
        span(self.read_width) == span(points_wide)
    }

    fn read_for_charts(&self, charts: &BTreeSet<String>) -> bool {
        match &self.read_shown {
            Some(read) => charts.is_subset(read),
            // A read of every chart asked for the owners of those on the page alone.
            None => self
                .owners
                .asked
                .answers(&self.graphs, Shown::Drawn(charts)),
        }
    }

    fn read_for_selection(&self, chosen: &Chosen) -> bool {
        if self.opening_wake {
            return false;
        }

        if let Some(pending) = &self.pending {
            return pending.matches(chosen);
        }

        // Where a point is one second, the second held reads the same under the pointer. One the
        // pointer showed is read again once the user holds it, since the page then keeps it.
        let same = self.points.level() == Level::Second && chosen.by == ChosenBy::Pointer;
        let by = self.read_by == chosen.by || same;
        (self.read_second, self.read_name) == (chosen.second, chosen.name) && by
    }

    /// The last second of the charts' range: the last recorded tick on a long one, since its
    /// summary can extend minutes or hours beyond it. Short charts draw only whole spans, so they
    /// end where the newest of ten seconds does, though the page may read longer ones than its
    /// graphs draw where the finer ones take too much memory.
    fn range_last(&self, seconds: &std::ops::Range<u64>) -> Option<u64> {
        let Some(wall) = self.newest_wall_ns else {
            return newest_end(&self.points)?.checked_sub(1);
        };
        let newest = wall / NANOSECONDS_PER_SECOND;
        if seconds.end - seconds.start > crate::time_range::LOADED_SECONDS {
            return Some(newest);
        }
        let span = self.points.level().min(Level::TenSeconds).span_seconds();
        Some(newest / span * span + span - 1)
    }

    /// The seconds the charts show of `range` where `last` is the newest second.
    fn range_seconds(&self, range: Range, last: u64) -> std::ops::Range<u64> {
        let anchor = self.anchor_at(last);
        let range = self.range_filled(range, self.range_picked, &anchor);
        let TimeWindow { first, span } = range.window(&anchor);
        first..first + span
    }

    /// What a range that follows the newest second is laid at where that second is `last`.
    fn anchor_at(&self, last: u64) -> Anchor {
        Anchor {
            selected: last,
            context_last: last,
            reach_seconds: self.reach_seconds(),
        }
    }

    /// Never extend a chart before its recording's retention has been read.
    fn reach_seconds(&self) -> u64 {
        self.retention_seconds
            .unwrap_or(crate::time_range::LOADED_SECONDS)
            .min(HISTORY_SECONDS_MAX)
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

/// What a read asks points to hold: the lines, the measures of `MEASURES` it ranks the Apps under,
/// the App whose programs it ranks and under which measures, none where it ranks none, and what
/// the board's graphs ask for themselves.
struct PointsAsked<'a> {
    lines: &'a [Line],
    temperatures: bool,
    app_measures: &'a [usize],
    programs: Option<(&'a AppKeyed, &'a [usize])>,
    questions: Vec<Question>,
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
    let points = Points::with_apps(asked.lines, asked.app_measures);
    let points = if asked.temperatures {
        points.with_temperatures()
    } else {
        points
    };
    let points = match asked.programs {
        Some((app, measures)) => points.with_groups(app.clone(), measures),
        None => points,
    };
    asked.questions.into_iter().fold(points, Points::asking)
}

/// Reads into `points` wall second `second`, of the run that read the reading `name` names or of
/// every run where that is none, and the ten seconds around it where the recording has let go of
/// the second itself.
pub(crate) fn read_second_or_span(
    reader: &mut Reader,
    recording: &Path,
    (second, name): (u64, Option<ReadingName>),
    points: &mut Points,
) -> Result<(), ReadError> {
    let seconds = second..second + 1;
    match name {
        Some(name) => reader.read_run_seconds(recording, seconds.clone(), name.run, points),
        None => reader.read_seconds(recording, seconds.clone(), points),
    }?;
    if points.count() == 0 && points.let_go_until(&seconds).is_some() {
        read_spans_around(reader, recording, &seconds, points)?;
    }
    Ok(())
}

/// How many of the last seconds a read of the newest reading takes at first, since a tick can land
/// late. Each read goes on from those held, and every ranking goes through each of them.
const NEWEST_SECONDS_MAX: u64 = 5;

/// Reads into `points` the last of `seconds` with a reading, on from what `points` hold of them:
/// the last few of their newest minute, whose file alone a read then opens, or else the last few,
/// or else that minute, or else all of them. Reads their spans of ten seconds where the recording
/// has let go of the seconds. When the tick took the newest of their readings.
fn read_newest(
    reader: &mut Reader,
    recording: &Path,
    seconds: &std::ops::Range<u64>,
    points: &mut Points,
) -> Result<Option<u64>, ReadError> {
    let newest_minute = (seconds.end - 1) / 60 * 60;
    let few = seconds.end.saturating_sub(NEWEST_SECONDS_MAX);
    let mut read_from = seconds.end;
    for first in [few.max(newest_minute), few, newest_minute, seconds.start] {
        let first = first.max(seconds.start);
        if first < read_from {
            reader.read_seconds_onward(recording, first..seconds.end, points)?;
            read_from = first;
        }
        if points.count() > 0 {
            break;
        }
    }
    if points.count() == 0 && points.let_go_until(seconds).is_some() {
        read_spans_around(reader, recording, seconds, points)?;
    }
    Ok(newest_reading_wall_ns(points))
}

/// Reads into `points` the spans of ten seconds that hold some of `seconds`, the shortest a
/// recording keeps past its first day.
fn read_spans_around(
    reader: &mut Reader,
    recording: &Path,
    seconds: &std::ops::Range<u64>,
    points: &mut Points,
) -> Result<(), ReadError> {
    let level = Level::TenSeconds;
    let span = level.span_seconds();
    let first = seconds.start / span * span; // floors to the start of its span
    let spans = first..seconds.end.next_multiple_of(span);
    reader.read_at(recording, spans, level, points)
}

/// When the tick took the newest reading of `points`, or the last second of their newest span
/// where they are spans, which name none within them. None where they hold none.
fn newest_reading_wall_ns(points: &Points) -> Option<u64> {
    let newest = points.count().checked_sub(1)?;
    if points.level() == Level::Second {
        return Some(points.place(newest).wall_ns);
    }
    Some((point_seconds(points, newest).end - 1) * NANOSECONDS_PER_SECOND)
}

/// The wall seconds point `index` of `points` stands for.
fn point_seconds(points: &Points, index: usize) -> std::ops::Range<u64> {
    let first = points.wall_second(index);
    first..first + points.level().span_seconds()
}

/// The name of the reading among `seconds` the page shows, as `shown_of` finds it, none where it
/// shows a span, which has none.
fn shown_name(
    seconds: &Points,
    chosen: Option<u64>,
    name: Option<ReadingName>,
) -> Option<ReadingName> {
    let shown = shown_of(seconds, chosen, name)?;
    (seconds.level() == Level::Second).then(|| seconds.place(shown).name())
}

/// The index among `seconds` of the point the page shows: where it chose second `chosen`, the
/// reading of it `name` names, the newest reading of it where `name` names none, or the span that
/// holds it where `seconds` are spans, and otherwise the newest. None where `seconds` hold no such
/// point.
fn shown_of(seconds: &Points, chosen: Option<u64>, name: Option<ReadingName>) -> Option<usize> {
    let newest = seconds.count().checked_sub(1)?;
    let Some(chosen) = chosen else {
        return Some(newest);
    };

    let mut of_chosen = (0..=newest)
        .rev()
        .skip_while(|&index| seconds.wall_second(index) > chosen)
        .take_while(|&index| point_seconds(seconds, index).contains(&chosen));
    match name.filter(|_| seconds.level() == Level::Second) {
        Some(name) => of_chosen.find(|&index| seconds.place(index).name() == name),
        None => of_chosen.next(),
    }
}
