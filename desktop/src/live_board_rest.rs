//! The rest of a board's charts between two reads of their range. Where each of their points stands
//! for several seconds, reading and ranking every App of the range for one more second draws
//! nothing new, so until the next point ends a read takes the newest second alone, for the
//! readouts. A point of a long range takes minutes or hours, so the table beside the charts, which
//! ranks every second read, is read again each minute meanwhile. Where each point is one second,
//! the charts rest until the next second is there, so a read of the second under the pointer takes
//! that second alone. The charts of a hold rest too, whatever their range, since they stand while
//! the user steps from one second to the next.
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::Points;

use super::work::Selection;
use super::{
    BoardAlone, Chosen, ChosenBy, Depth, FilesChart, FilesError, Laid, LastRead,
    NANOSECONDS_PER_SECOND, NEWEST_TRAIL_SECONDS, Page, REACH_PLOT_POINTS_MIN, point_seconds,
    shown_of, since_epoch,
};
use crate::data::Panel;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{OwnersDrawn, files_point_index, page_panels};
use crate::live_source_mode::SourceMode;

/// The longest the table goes without a read, so an App that starts is listed within a minute, and
/// the longest the charts of a hold do that read every second.
const REST_SECONDS_MAX: u64 = 60;
/// How far back the newest second may lie for the readouts to follow it while the charts rest.
const NEWEST_REACH_SECONDS: u64 = 60;

/// What a board's charts were read for, and the clock's seconds that read serves.
#[derive(Clone)]
pub(super) struct BoardRest {
    laid: Laid,
    pub(super) seconds: std::ops::Range<u64>,
    /// The second whose reading completes the next point, where the charts read every second and
    /// move on. The read that finds it draws them, since their edge soon reaches that point.
    completes: Option<u64>,
    /// What the table is of while the charts rest.
    table: TableRest,
}

/// The wall seconds a table under charts that rest is of, and the clock's second from which it is
/// to be read again, none where it stands as long as the charts do.
#[derive(Clone)]
struct TableRest {
    seconds: std::ops::Range<u64>,
    until: Option<u64>,
}

/// The first second after `newest` at which a point ends on any plot of a board over `length`
/// seconds, whose widest is `points_wide` wide and whose readings stand `stride_seconds` apart. A
/// graph whose point waited for that of a wider one stopped until it came.
pub(super) fn next_point_seconds(
    newest: u64,
    length: u64,
    (points_wide, stride_seconds): (u32, u64),
) -> u64 {
    let widths = REACH_PLOT_POINTS_MIN.min(points_wide)..=points_wide;
    let spans = crate::charts::board_spans_seconds(length, widths, stride_seconds);
    // Points end at the multiples of their span.
    let Some(next) = spans.map(|span| (newest / span + 1) * span).min() else {
        unreachable!("the widest plot of a board draws points of some length");
    };
    next
}

impl LiveDashboard {
    /// The longest a board's charts rest until their next point ends, which is as long as the
    /// points of the plot that draws the shortest ones, no time where the files drew none.
    pub(crate) fn files_board_rests_max(&self) -> u64 {
        let Some(chart) = self.files_chart_shown() else {
            return 0;
        };
        let length = chart.panels_seconds.end - chart.panels_seconds.start;
        let widths = REACH_PLOT_POINTS_MIN.min(chart.read_width)..=chart.read_width;
        let stride_seconds = chart.graphed().level().span_seconds();
        let mut spans = crate::charts::board_spans_seconds(length, widths, stride_seconds);
        spans.next().unwrap_or(0)
    }
}

impl Page {
    /// What the later pages of this one start from while its charts rest, which is all of it but
    /// what a read of the newest second replaces, and the seconds that read goes on from.
    pub(super) fn board_rest_begin(&self, next: &mut Self) {
        next.points = Arc::clone(&self.points);
        next.seconds.clone_from(&self.seconds);
        next.finer.points.clone_from(&self.finer.points);
        next.seconds_kept_from = self.seconds_kept_from;
        next.highest_kept_from = self.highest_kept_from;
        next.read_shown.clone_from(&self.read_shown);
        next.board.range.clone_from(&self.board.range);
        next.board.whole = Arc::clone(&self.board.whole);
        next.rest.clone_from(&self.rest);
    }
}

/// Puts the highest reading of the one singled out in each of `panels` that draws it alone, as
/// `apps` describe them, over the wall seconds `second` that one of `points` stands for.
fn board_alone_highs(
    apps: &[OwnersDrawn],
    panels: &mut [Panel],
    (points, second): (&Points, &std::ops::Range<u64>),
) -> Result<(), ReadError> {
    for panel in panels.iter_mut().filter(|panel| panel.board.alone) {
        if let Some(chart) = apps.iter().find(|chart| chart.id() == panel.id) {
            chart.put_highs(panel, points, (&[], second))?;
        }
    }
    Ok(())
}

impl FilesChart {
    /// The charts at the newest second the readouts read, before a chosen second takes its place.
    pub(super) fn read_board_newest(&self) -> Result<BoardAlone, FilesError> {
        self.read_board_alone(None)
    }

    /// The charts at the second the user holds, since a point that stands for many seconds says
    /// what none of them read. Under the pointer, which shows the points themselves, only at a
    /// second none of them stands for, as none stands for a second of the span the newest is still
    /// filling, so a second that was read never looks like one that was missed.
    pub(super) fn read_board_apart(&self) -> Result<BoardAlone, FilesError> {
        let named = self.read_name.is_some() && self.readouts_span().is_none();
        let Some(chosen) = self.read_second.filter(|_| !named) else {
            return Ok(None);
        };
        let point = files_point_index(self.graphed(), &self.reach_seconds, chosen, None);
        if self.read_by == ChosenBy::Pointer && point.is_some() {
            return Ok(None);
        }
        self.read_board_alone(Some(chosen))
    }

    /// The charts at `chosen` alone, or at the newest second the readouts read, none where the
    /// charts' own points hold it or no newest one was read. A chosen second nobody read has no
    /// charts, so the page says it was missed rather than show the mean of those around it.
    fn read_board_alone(&self, chosen: Option<u64>) -> Result<BoardAlone, FilesError> {
        if self.points_hold(chosen) {
            return Ok(None);
        }
        let Some(newest) = shown_of(&self.seconds, chosen, None) else {
            return Ok(chosen.map(|_| Arc::default()));
        };

        let mut apps = self
            .app_colors
            .board_apps_beside(
                &self.graphs,
                &self.seconds,
                (self.read_charts(), &self.owners.asked),
            )
            .map_err(FilesError::Read)?;
        let second = point_seconds(&self.seconds, newest);
        let charts = self.read_charts();
        let panels = page_panels(
            &self.graphs,
            &self.seconds,
            &mut apps,
            (&second, None),
            charts,
            None,
        )
        .map_err(FilesError::Chart)?;
        let mut panels: Vec<_> = panels.into_iter().map(Rc::unwrap_or_clone).collect();
        if self.seconds.level() > Level::Second {
            board_alone_highs(&apps, &mut panels, (&self.seconds, &second))
                .map_err(FilesError::Read)?;
        }
        Ok(Some(Arc::new(panels)))
    }

    /// Takes the newest second and the rest that follow a read of the charts at `now_second`.
    pub(super) fn board_read_ends(
        &mut self,
        laid: Laid,
        now_second: u64,
    ) -> Result<(), FilesError> {
        if self.read_second.is_none() {
            self.board_newest = self.read_board_newest()?;
        }
        self.board_apart = self.read_board_apart()?;
        self.board_held_keep();
        self.rest = self.board_rest_after(laid, now_second);
        Ok(())
    }

    /// The rest that begins with a read of a board's charts at `now_second`, none where the charts
    /// show more than the range alone, the pointer drags them, which has them name their Apps in
    /// the order it met them, or the recorder starts, whose first second moves them.
    pub(super) fn board_rest_after(&self, laid: Laid, now_second: u64) -> Option<BoardRest> {
        if self.read_name.is_some() || self.inspected.is_some() || self.starts_at.is_some() {
            return None;
        }
        if self.depth != Depth::Full {
            return None;
        }
        if self.points.level() == Level::Second {
            return self.board_rest_after_seconds(laid, now_second);
        }

        let length = self.panels_seconds.end - self.panels_seconds.start;
        let stride_seconds = self.graphed().level().span_seconds();
        // The files hold a second one second later.
        let newest = now_second.saturating_sub(NEWEST_TRAIL_SECONDS);
        let point = (self.read_width, stride_seconds);
        let next = next_point_seconds(newest, length, point);
        let follows = matches!(laid, Laid::Newest(_));
        // The seconds that complete a point can come late, and nothing else tells of them.
        let end = self
            .newest_wall_ns
            .map(|wall| wall / NANOSECONDS_PER_SECOND + 1);
        let late = end.is_some_and(|end| next_point_seconds(end, length, point) < next);
        let until = if follows && late {
            next.min(now_second + REST_SECONDS_MAX)
        } else {
            next
        };
        Some(BoardRest {
            laid,
            seconds: now_second..until + NEWEST_TRAIL_SECONDS,
            completes: None,
            table: TableRest {
                seconds: self.panels_seconds.clone(),
                until: follows.then_some(now_second + REST_SECONDS_MAX),
            },
        })
    }

    /// The same for charts that read every second.
    fn board_rest_after_seconds(&self, laid: Laid, now_second: u64) -> Option<BoardRest> {
        let table = TableRest {
            seconds: self.panels_seconds.clone(),
            until: None,
        };
        if matches!(laid, Laid::Held(_)) {
            return Some(BoardRest {
                laid,
                seconds: now_second..now_second + REST_SECONDS_MAX,
                completes: None,
                table,
            });
        }

        let length = self.panels_seconds.end - self.panels_seconds.start;
        let end = self.newest_wall_ns? / NANOSECONDS_PER_SECOND + 1;
        let next = next_point_seconds(end, length, (self.read_width, 1));
        Some(BoardRest {
            laid,
            // A second that is late or was missed ends the rest too.
            seconds: now_second..next + NEWEST_TRAIL_SECONDS,
            completes: Some(next - 1),
            table,
        })
    }

    /// Ends the rest where the next second completes a point, as the files that changed most
    /// likely hold that second, so the read of the charts finds it rather than one before it.
    pub(super) fn board_rest_end_due(&mut self) {
        let newest = self
            .newest_wall_ns
            .map(|wall| wall / NANOSECONDS_PER_SECOND);
        self.rest.take_if(|rest| {
            let completes = rest.completes;
            completes.is_some_and(|second| newest.is_some_and(|newest| second <= newest + 1))
        });
    }

    /// Whether the charts already drawn serve `selection` at `now`, so its read can take the
    /// readouts' seconds alone. Not once a read of others, left before it ended, let go of the
    /// owners a second under them ranks.
    pub(super) fn board_rests(&self, selection: &Selection, now: SystemTime) -> bool {
        let Some(rest) = &self.rest else {
            return false;
        };
        let Ok(now) = since_epoch(now) else {
            return false;
        };

        self.source() == SourceMode::Live
            && self.last_read == LastRead::Succeeded
            && self.read_since_hidden
            && !self.opening_wake
            && !self.owners.awaited
            && !self.opened.awaits()
            && self.points.holds_owners()
            && self.read_for_layout()
            && selection.graphs == self.graphs
            && selection.placed == self.placed
            && selection.laid == rest.laid
            && self.range_length_stands(selection, now.as_secs())
            && self.programs_serve(selection.programs.as_ref())
            && self.table_listed.serves(&selection.table)
            && self.sensors_listed == selection.sensors
            && self.condense == selection.condense
            && self.app_colors.board_singled() == selection.singled.as_ref()
            && selection.name.is_none()
            && selection.inspected.is_none()
            && rest.seconds.contains(&now.as_secs())
    }

    /// Whether a read for `selection` at `now_second` lays its range as long as the charts show it,
    /// which changes as a young recording fills more of it and once the user picks it.
    fn range_length_stands(&self, selection: &Selection, now_second: u64) -> bool {
        let Laid::Newest(range) = selection.laid else {
            return true;
        };
        let last = self.anchor_at(now_second.saturating_sub(NEWEST_TRAIL_SECONDS));
        let drawn_last = self.anchor_at(self.panels_seconds.end.saturating_sub(1));
        self.range_filled(range, selection.range_picked, &last)
            == self.range_filled(range, self.range_picked, &drawn_last)
    }

    /// Reads the table of the range that ends at the newest second up to `now_second` again, under
    /// charts that keep their points, and gives how long it stands. An App they do not draw yet is
    /// gray in it until their next point.
    fn board_rest_table(&mut self, laid: Laid, now_second: u64) -> Result<TableRest, FilesError> {
        let drawn = Arc::clone(&self.page.points);
        let seconds_kept_from = self.seconds_kept_from;
        let led = self.programs_app();
        let mut seconds = self.read_range(laid, now_second, led.as_ref())?;
        let mut tables = self.read_board_tables(&seconds).map_err(FilesError::Read)?;
        let leader = tables.leader();
        if leader.is_some() && leader != led.as_ref() {
            let leader = leader.cloned();
            seconds = self.read_range(laid, now_second, leader.as_ref())?;
            tables = self.read_board_tables(&seconds).map_err(FilesError::Read)?;
        }

        let page = &mut self.page;
        page.points = drawn;
        page.seconds_kept_from = seconds_kept_from;
        page.board.range = tables.range;
        page.board.whole = tables.whole;
        page.board.programs.range = tables.programs.range;
        Ok(TableRest {
            seconds,
            until: Some(now_second + REST_SECONDS_MAX),
        })
    }

    /// Reads the readouts of the newest second up to `now`, or of the second `chosen`, under
    /// charts that rest, and the table where a minute has passed. Whether they rest on, since
    /// without a newest second, with one that completes a point and while the recorder starts, the
    /// charts are to be read too.
    pub(super) fn board_rest_read(
        &mut self,
        now: SystemTime,
        chosen: &Chosen,
    ) -> Result<bool, FilesError> {
        self.last_read = LastRead::Failed;
        let shown = self.read_shown.take();
        self.read_for(chosen)?;
        self.read_shown = shown;

        let newest_wall_ns_before = self.newest_wall_ns;
        let now_second = since_epoch(now)?.as_secs();
        let last = now_second + 1; // exclusive
        if let Some(watch) = &mut self.page.watch {
            // A new day begins under charts that rest as it does under charts that are read.
            let charts = self.page.panels_seconds.start..last;
            let chosen = self.page.read_second.map(|second| second..second + 1);
            watch.follow_days(&self.page.recording, charts, chosen);
        }
        let Some(mut rest) = self.rest.take() else {
            unreachable!("charts rest from the read that drew them");
        };
        if (rest.table.until).is_some_and(|until| now_second >= until) {
            rest.table = self.board_rest_table(rest.laid, now_second)?;
            if self.starts_at.is_some() {
                return Ok(false);
            }
        }
        let completes = rest.completes;
        // Under a hold's charts of seconds no newer second is shown.
        if self.points.level() != Level::Second || completes.is_some() {
            let reach = last.saturating_sub(NEWEST_REACH_SECONDS)..last;
            self.newest_wall_ns = self.read_newest_within(reach)?;
        }
        let Some(newest_wall_ns) = self.newest_wall_ns else {
            return Ok(false);
        };
        if completes.is_some_and(|second| second <= newest_wall_ns / NANOSECONDS_PER_SECOND) {
            // The read of the charts is the one that times the second it found.
            self.newest_wall_ns = newest_wall_ns_before;
            return Ok(false);
        }

        self.board_newest = self.read_board_newest()?;
        if let Some(chosen) = self.read_second {
            self.read_chosen_second(chosen)?;
        }
        self.board_apart = self.read_board_apart()?;
        self.summary = Some(self.readouts());
        self.board.second = self.read_board_second().map_err(FilesError::Read)?;
        self.board.programs.second = self.programs_second().map_err(FilesError::Read)?;
        self.board_held_keep();
        let end = self.readings_end(rest.laid, now_second);
        self.board.processes = self.read_processes((&rest.table.seconds, end))?;
        self.rest = Some(rest);
        self.drawn_time(newest_wall_ns_before);
        self.last_read = LastRead::Succeeded;
        Ok(true)
    }
}
