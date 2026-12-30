//! The page or the range the user is about to turn to, read from the moment the pointer comes to
//! its tab or its row. The press follows a tenth of a second or more later, which is about what the
//! read takes, so it finds the page read.
use std::sync::Arc;
use std::task::{self, Poll, Waker};
use std::time::{Duration, Instant};

use gpui::Context;

use super::super::{Chosen, FilesChart, Laid, LastRead, LiveDashboard, Page, Panel};
use super::{Active, Job, Queue, Selection, Worker, page_wait, worker_poll};
use crate::range_words::Asked;
use crate::time_range::Range;

/// How long a pointer has to rest on a tab or a range for its page to be let go of, since every
/// second recorded meanwhile is read for two pages.
const AHEAD_MAX: Duration = Duration::from_secs(5);

/// A page read before it is shown.
pub(in super::super) struct Ahead {
    selection: Arc<Selection>,
    /// The width in points of its widest plot.
    plot_points: u32,
    until: Instant,
    worker: Worker,
    /// Ends the read once nobody waits for it.
    owner: Arc<()>,
}

impl Ahead {
    /// Begins the read of `page` for `selection`, beside that of the page `chart` shows. `panels`
    /// are the charts the read before it drew for the same selection, which no page took.
    fn begin(
        chart: &FilesChart,
        (page, panels): (Page, Option<Vec<Panel>>),
        (selection, plot_points, until): (Arc<Selection>, u32, Instant),
        cx: &Context<LiveDashboard>,
    ) -> Self {
        let mut next = FilesChart::with_page(page);
        let now = (chart.window.clock)();
        next.window.clock = Box::new(move || now);
        next.window.serial = Arc::clone(&chart.window.serial);
        next.window.live.clone_from(&chart.window.live);
        next.window.starting = crate::live_launch::collector_starts(cx);
        next.window.plot_points = plot_points;
        next.window.shown = Some(selection.placed.clone());
        let owner = Arc::new(());
        // The list of every process, whose queue ends with `next`, waits for the press.
        let mut job = Job::take(&mut next, Arc::clone(&selection));
        job.owner = Arc::downgrade(&owner);
        job.panels_untaken = panels;
        Self {
            selection,
            plot_points,
            until,
            worker: job.begin(cx),
            owner,
        }
    }

    /// Whether it reads what `selection` asks for.
    pub(super) fn answers(&self, selection: &Selection) -> bool {
        *self.selection == *selection
    }

    /// The queue of the page now that it is asked for, which its read then answers.
    pub(super) fn queue(self, cx: &Context<LiveDashboard>) -> Queue {
        let waiting = page_wait(&self.selection, &self.worker, cx);
        Queue {
            active: Some(Active {
                selection: self.selection,
                started: cx.background_executor().now(),
                worker: self.worker,
                long: false,
            }),
            owner: self.owner,
            waiting: Some(waiting),
            ..Queue::default()
        }
    }
}

impl LiveDashboard {
    /// Begins to read the files for the page `route`, whose tab the pointer came to.
    pub(crate) fn files_ahead(&mut self, route: &str, cx: &mut Context<Self>) {
        if self.request.route == route || !self.files_ahead_reads() {
            return;
        }
        let selection = self.page_selection_on(route);
        self.files_ahead_begin(selection, route, cx);
    }

    /// Begins to read the files for the range `asked` names, whose row the pointer came to.
    pub(crate) fn files_ahead_range(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let range = self.range_followed(asked);
        let range = range.filter(|range| self.page_laid() != Laid::Newest(*range));
        let Some(range) = range.filter(|_| self.files_ahead_reads()) else {
            return;
        };
        let selection = self.page_selection_over(range);
        let route = self.request.route.clone();
        self.files_ahead_begin(selection, &route, cx);
    }

    /// Whether the page the user looks at reads files for the next one.
    fn files_ahead_reads(&self) -> bool {
        self.files_chart_draws() && !self.settings.open && self.edit().is_none()
    }

    /// Begins to read the files for `selection` of the page `route`.
    fn files_ahead_begin(&mut self, selection: Selection, route: &str, cx: &mut Context<Self>) {
        let until = cx.background_executor().now() + AHEAD_MAX;
        let Some(chart) = &mut self.files_chart else {
            unreachable!("a page the files draw has files");
        };
        if chart.last_read != LastRead::Succeeded {
            return;
        }
        let mut page = chart.page.following();
        page.readers = chart.page.readers.apart();
        let asked = (
            Arc::new(selection),
            chart.window.plot_points_of(route),
            until,
        );
        chart.ahead = Some(Ahead::begin(chart, (page, None), asked, cx));
    }

    /// The second `range` was picked at, where its read began as the pointer came to its row.
    pub(crate) fn files_ahead_picked(&self, range: Range) -> Option<u64> {
        let ahead = self.files_chart.as_ref()?.ahead.as_ref()?;
        (ahead.selection.laid == Laid::Newest(range))
            .then_some(ahead.selection.range_picked)
            .flatten()
    }

    /// Lets go of what was read for a page or a range the pointer left.
    pub(crate) fn files_ahead_let_go(&mut self) {
        if let Some(chart) = &mut self.files_chart {
            chart.ahead = None;
        }
    }

    /// Reads what the files hold more of for the page read ahead too, once its last read ended.
    pub(in super::super) fn files_ahead_follow(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        let Some(ahead) = &chart.ahead else {
            return;
        };
        if ahead.until <= now {
            chart.ahead = None;
            return;
        }
        let mut waits_for_nothing = task::Context::from_waker(Waker::noop());
        let Poll::Ready(read) = worker_poll(&ahead.worker, &mut waits_for_nothing) else {
            return;
        };
        let Some(finished) = read else {
            unreachable!("the page still owns the read");
        };
        let asked = (Arc::clone(&ahead.selection), ahead.plot_points, ahead.until);
        let page = (*finished.page, finished.panels);
        chart.ahead = Some(Ahead::begin(chart, page, asked, cx));
    }

    /// What the page `route` would ask the files for, were it shown.
    fn page_selection_on(&mut self, route: &str) -> Selection {
        // What a page asks follows from the whole of its state, so it turns there and back.
        let shown = std::mem::replace(&mut self.request.route, route.to_owned());
        self.board.arrange_as(route);
        let chosen = Chosen::of(&self.request, None, self.hold.as_ref());
        let selection = Selection {
            inspected: None,
            ..self.page_selection_of(&chosen)
        };
        self.board.arrange_as(&shown);
        self.request.route = shown;
        selection
    }

    /// What the page would ask the files for, were `range` picked now, which lets go of any second
    /// held.
    fn page_selection_over(&self, range: Range) -> Selection {
        let mut request = self.request.clone();
        request.second = None;
        Selection {
            laid: Laid::Newest(range),
            range_picked: self.range_picked_second(),
            picked: false,
            glance: false,
            ..self.page_selection_of(&Chosen::of(&request, None, None))
        }
    }
}
