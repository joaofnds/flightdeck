//! What the page holds of what keeps coming back. A worker reads the minutes and counts in them
//! beside the page: the last day first, which shows without a wait, and then the days before it.
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui::{Context, Pixels, Point, ScrollHandle, Task};
use recording_files::read::Reader;

use super::files_chart::FilesError;
use super::{LiveDashboard, Presence};
use crate::chart_axes::day_start;
use crate::charts::facts::share;
use crate::live_board::Module;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_happened::{Happening, happened};
use crate::live_lasting::{Lasting, Outgrowing, outgrowing, still_going};
use crate::live_projection::AppKeyed;
use crate::live_repeats::{Found, Kind, Repeats};
use crate::live_simple::Part;
use crate::live_week::{DAY, Week};

/// How many days the week shows, today's with them.
const WEEK_DAYS: usize = 7;
/// How far before the day the first read reaches, so what began before it is found whole.
const BEFORE_DAY: u64 = 4 * 3_600;

/// How long after the last minute recorded a count is still of now. One is made each minute.
const LATELY_SECONDS: u64 = 5 * 60;

/// The time over which the page counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Span {
    #[default]
    Day,
    Week,
}

impl Span {
    pub(crate) const ALL: [Self; 2] = [Self::Day, Self::Week];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Week => "Week",
        }
    }
}

/// What the page lists the times by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Told {
    #[default]
    Kinds,
    Apps,
}

impl Told {
    pub(crate) const ALL: [Self; 2] = [Self::Kinds, Self::Apps];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Kinds => "By what happened",
            Self::Apps => "By app",
        }
    }
}

/// Whose times a lane draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaneOf {
    Kind(Kind),
    /// The App in this place of those listed.
    App(usize),
}

/// The second the pointer is on in a lane, and where that is in the window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pointed {
    pub(crate) lane: LaneOf,
    pub(crate) second: u64,
    /// How many seconds a few points of the lane stand for, within which a time is still meant.
    pub(crate) reach: u64,
    pub(crate) position: Point<Pixels>,
}

/// What a worker counted.
pub(crate) struct Counted {
    day: Repeats,
    /// None before the days before the last were read.
    week: Option<Repeats>,
    happened: Vec<Happening>,
    /// The second from which on `happened` leaves nothing out.
    from: u64,
    /// Where the last minute somebody recorded ends.
    recorded_end: u64,
    /// Nothing before the whole week was read, since until then no beginning is known.
    still_going: Vec<Lasting>,
    outgrowing: Option<Outgrowing>,
}

/// What the user chose of the page, and what it last counted.
#[derive(Default)]
pub(crate) struct RepeatsState {
    pub(crate) span: Span,
    pub(crate) told: Told,
    /// The kind whose times are listed.
    pub(crate) open: Option<Kind>,
    /// The App whose times stand out from the others'.
    pub(crate) apart: Option<AppKeyed>,
    pub(crate) pointed: Option<Pointed>,
    pub(crate) scroll: ScrollHandle,
    week: Week,
    /// What read the week last, none while it reads and before it first did. It keeps what it
    /// decoded of the files of the last hours, so the next read opens only those that are new.
    reader: Option<Reader>,
    counted: Option<Rc<Counted>>,
    /// The seconds the last read was for, and the first of them it had to reach.
    asked: Option<(Range<u64>, u64)>,
    reading: Option<Reading>,
    failed: bool,
}

struct Reading {
    since: Instant,
    long: bool,
    _worker: Task<()>,
}

impl RepeatsState {
    /// Lets go of what was counted, as of a recording the app leaves. What the user chose stays.
    pub(crate) fn forget(&mut self) {
        *self = Self {
            span: self.span,
            told: self.told,
            ..Self::default()
        };
    }

    /// How many files the week's reader opened since it was made, none before it read.
    #[cfg(test)]
    pub(crate) fn files_read(&self) -> Option<u64> {
        self.reader.as_ref().map(Reader::files_read)
    }

    /// Where the last minute counted ends, none before any was.
    #[cfg(test)]
    pub(crate) fn recorded_end(&self) -> Option<u64> {
        self.counted.as_ref().map(|counted| counted.recorded_end)
    }

    /// What came back over the time the user chose, none before it was counted.
    pub(crate) fn shown(&self) -> Option<&Repeats> {
        let counted = self.counted.as_ref()?;
        match self.span {
            Span::Day => Some(&counted.day),
            Span::Week => counted.week.as_ref(),
        }
    }

    /// Whether the page has waited so long for what it shows that it should say so.
    pub(crate) fn waits_long(&self) -> bool {
        self.shown().is_none() && self.reading.as_ref().is_some_and(|reading| reading.long)
    }

    /// What is still going at `newest`, nothing before the week was counted, nor where that was too
    /// long ago to say so of now, as after the window was closed.
    pub(crate) fn still_going(&self, newest: u64) -> &[Lasting] {
        let counted = self.counted_lately(newest);
        counted.map_or(&[], |counted| &counted.still_going)
    }

    /// The program that outgrew all others at `newest`, none where none did.
    pub(crate) fn outgrowing(&self, newest: u64) -> Option<&Outgrowing> {
        self.counted_lately(newest)?.outgrowing.as_ref()
    }

    /// Whether what was counted reaches wall second `second`, or ends too shortly before it to have
    /// missed much.
    pub(crate) fn counted_to(&self, second: u64) -> bool {
        self.counted_lately(second).is_some()
    }

    fn counted_lately(&self, newest: u64) -> Option<&Counted> {
        let counted = self.counted.as_deref()?;
        (counted.recorded_end + LATELY_SECONDS >= newest).then_some(counted)
    }

    /// Whether the last read failed.
    pub(crate) const fn failed(&self) -> bool {
        self.failed
    }
}

/// What a read of `week` that ends with `seconds` counted.
fn count(week: &Week, whole: bool) -> Counted {
    let seconds = week.seconds().clone();
    let found = Found::of(week);
    let end = seconds.end;
    let week_first = days_before(end).first().map_or(end, |day| day.start);
    let still_going = if whole { still_going(week) } else { Vec::new() };
    Counted {
        day: found.within(end.saturating_sub(DAY)..end),
        week: whole.then(|| found.within(week_first..end)),
        happened: if seconds.is_empty() {
            Vec::new()
        } else {
            happened(&week.lines(), &seconds)
        },
        from: if whole { 0 } else { end.saturating_sub(DAY) },
        recorded_end: week.recorded().last().map_or(0, |last| last.end),
        outgrowing: outgrowing(week, &still_going),
        still_going,
    }
}

/// The days the week that ends with wall second `end` shows, the oldest first, each whole but the
/// last.
pub(crate) fn days_before(end: u64) -> Vec<Range<u64>> {
    let mut days = Vec::with_capacity(WEEK_DAYS);
    let mut until = end;
    for _ in 0..WEEK_DAYS {
        let Some(last) = until.checked_sub(1) else {
            break;
        };
        let start = day_start(last);
        days.push(start..until);
        until = start;
    }
    days.reverse();
    days
}

impl LiveDashboard {
    /// Whether the page shows what keeps coming back.
    pub(crate) fn repeats_stand(&self) -> bool {
        let mut modules = self.board.dashboard.modules.iter();
        self.board_shown()
            && !self.simple_shown()
            && modules.any(|(module, _)| *module == Module::Repeats)
    }

    /// Whether anything on the page follows the range the user picks. What keeps coming back is
    /// counted over a time of its own.
    pub(crate) fn board_follows_range(&self) -> bool {
        let mut modules = self.board.dashboard.modules.iter();
        let follows = self.edit().is_some()
            || !self.repeats_stand()
            || modules.any(|(module, _)| *module != Module::Repeats);
        self.board_shown() && follows
    }

    /// Whether the page shows anything counted in the minutes of the week.
    fn repeats_wanted(&self) -> bool {
        self.repeats_stand() || self.happened_needs_week() || self.lasting_wanted()
    }

    /// Whether what the page shows of the week is counted, or nothing on it is.
    #[cfg(feature = "automation")]
    pub(crate) fn repeats_counted(&self) -> bool {
        if !self.repeats_wanted() {
            return true;
        }
        let state = &self.board.repeats;
        let whole = (state.counted.as_ref()).is_some_and(|counted| counted.week.is_some());
        state.reading.is_none() && (whole || state.failed)
    }

    /// Counts again once a minute has passed, and goes on to the days before the last one once
    /// that is counted. Does nothing on a page that shows none of it.
    pub(super) fn repeats_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.repeats_wanted() {
            return;
        }
        let state = &mut self.board.repeats;
        if let Some(reading) = &mut state.reading {
            let long = reading.since.elapsed() >= super::files_chart::LONG_READ;
            if !std::mem::replace(&mut reading.long, long) && long {
                cx.notify();
            }
            return;
        }
        if matches!(self.presence, Presence::Hidden | Presence::Hiding) {
            return;
        }
        let Some(newest) = self.newest_second() else {
            return;
        };
        let oldest = (newest + 1).saturating_sub(self.range_reach_seconds());
        let seconds = Week::seconds_of(oldest, newest);
        let day = seconds
            .end
            .saturating_sub(DAY + BEFORE_DAY)
            .max(seconds.start);
        let state = &self.board.repeats;
        let first = if state.week.reaches(day) {
            seconds.start
        } else {
            day
        };
        let asked = (seconds, first);
        if state.asked.as_ref() == Some(&asked) {
            return;
        }
        self.repeats_read(asked, cx);
    }

    fn repeats_read(&mut self, asked: (Range<u64>, u64), cx: &mut Context<Self>) {
        let Some((recording, reader)) = self.files_reader_beside() else {
            return;
        };
        let state = &mut self.board.repeats;
        state.asked = Some(asked.clone());
        let mut reader = state.reader.take().unwrap_or(reader);
        let mut week = state.week.clone();
        let worker = cx.background_executor().spawn(async move {
            let (seconds, first) = asked;
            let whole = first == seconds.start;
            let read = week.read((&mut reader, &recording), seconds, first);
            let read = read.map(|()| {
                let counted = count(&week, whole);
                (week, counted)
            });
            (read, reader)
        });
        let ready = cx.spawn(async move |view, cx| {
            let (read, reader) = worker.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    page.board.repeats.reader = Some(reader);
                    page.repeats_ready(read, cx);
                });
            }
        });
        state.reading = Some(Reading {
            since: Instant::now(),
            long: false,
            _worker: ready,
        });
    }

    /// Keeps what was counted before where the files refuse this read, and says so.
    fn repeats_ready(
        &mut self,
        read: Result<(Week, Counted), recording_files::ReadError>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.board.repeats;
        state.reading = None;
        state.failed = read.is_err();
        match read {
            Ok((week, counted)) => {
                state.week = week;
                self.repeats_keep(counted);
            }
            Err(error) => eprintln!("what keeps coming back: {}", FilesError::Read(error)),
        }
        cx.notify();
    }

    /// Shows what was counted, and turns the Simple page to memory where a program outgrew all
    /// others.
    fn repeats_keep(&mut self, counted: Counted) {
        let state = &self.board.repeats;
        let lately = state.counted_lately(counted.recorded_end);
        let first = lately.is_none_or(|last| last.week.is_none());
        // Nothing turns under its reader but the page they just opened, nor over one they hold.
        let unread = !self.simple_shown() || (first && self.charts_follow_newest());
        if counted.outgrowing.is_some() && unread && !self.board.part_picked {
            self.board.part = Part::Memory;
        }
        self.board.repeats.counted = Some(Rc::new(counted));
        self.repeats_color();
    }

    /// Shows `week` as if the files had it.
    #[cfg(test)]
    pub(crate) fn repeats_given(&mut self, week: Week, cx: &mut Context<Self>) {
        self.repeats_given_of((week, true), cx);
    }

    /// Shows the last day of `week` as if the days before it were yet to be read.
    #[cfg(test)]
    pub(crate) fn repeats_given_day(&mut self, week: Week, cx: &mut Context<Self>) {
        self.repeats_given_of((week, false), cx);
    }

    #[cfg(test)]
    fn repeats_given_of(&mut self, (week, whole): (Week, bool), cx: &mut Context<Self>) {
        let counted = count(&week, whole);
        self.board.repeats.week = week;
        self.repeats_keep(counted);
        cx.notify();
    }

    /// Gives a color to each App named beside a time that has none yet.
    fn repeats_color(&self) {
        let counted = self.board.repeats.counted.as_ref();
        let (Some(counted), Some(colors)) = (counted, self.files_app_colors_own()) else {
            return;
        };
        let repeats = counted.week.as_ref().unwrap_or(&counted.day);
        let mut stacks: Vec<Vec<(AppKeyed, f64)>> = Vec::new();
        for kind in &repeats.kinds {
            let leaders = kind.leaders().into_iter();
            let part = |count| f64::from(share(count, crate::charts::number(kind.times.len())));
            let leaders = leaders.map(|(app, count)| (app, part(crate::charts::number(count))));
            stacks.push(leaders.collect());
            let mut beside = kind.times.iter().flat_map(|time| &time.ahead);
            stacks.extend(beside.by_ref().map(|ahead| vec![(ahead.app.clone(), 0.0)]));
        }
        let apps = repeats.apps.iter();
        stacks.extend(apps.map(|own| vec![(own.app.clone(), 0.0)]));
        let going = counted.still_going.iter();
        stacks.extend(going.map(|lasting| vec![(lasting.app.clone(), 0.0)]));
        colors.board_give(&stacks);
    }

    /// What stood out in wall seconds `seconds` minute by minute, the newest first, none where
    /// those minutes are not read yet.
    pub(crate) fn happened_in_week(&self, seconds: &Range<u64>) -> Option<Vec<Happening>> {
        let counted = self.board.repeats.counted.as_ref()?;
        if seconds.start < counted.from {
            return None;
        }
        let reaches = |happening: &&Happening| {
            happening.seconds.start < seconds.end && happening.seconds.end > seconds.start
        };
        Some(counted.happened.iter().filter(reaches).cloned().collect())
    }

    pub(crate) fn repeats_span(&mut self, span: Span, cx: &mut Context<Self>) {
        self.board.repeats.span = span;
        self.board.repeats.pointed = None;
        cx.notify();
    }

    pub(crate) fn repeats_told(&mut self, told: Told, cx: &mut Context<Self>) {
        self.board.repeats.told = told;
        self.board.repeats.pointed = None;
        self.board.repeats.scroll = ScrollHandle::default();
        cx.notify();
    }

    /// Lists the times of `kind`, or closes the list where it is open.
    pub(crate) fn repeats_open(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let open = &mut self.board.repeats.open;
        *open = (*open != Some(kind)).then_some(kind);
        cx.notify();
    }

    /// Has the times in which `app` did most stand out, or all of them alike again.
    pub(crate) fn repeats_apart(&mut self, app: &AppKeyed, cx: &mut Context<Self>) {
        let apart = &mut self.board.repeats.apart;
        *apart = (apart.as_ref() != Some(app)).then(|| app.clone());
        cx.notify();
    }

    pub(crate) fn repeats_point(&mut self, pointed: Option<Pointed>, cx: &mut Context<Self>) {
        if self.board.repeats.pointed != pointed {
            self.board.repeats.pointed = pointed;
            cx.notify();
        }
    }

    /// Goes to the page of every graph with `seconds` in them, and what came just before and after.
    pub(crate) fn repeats_show(&mut self, seconds: &Range<u64>, cx: &mut Context<Self>) {
        self.board.repeats.pointed = None;
        self.navigate(EVERYTHING_ROUTE, cx);
        self.happened_show(seconds, cx);
    }
}
