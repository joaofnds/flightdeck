//! The page the user is about to turn to, read from the moment the pointer comes to its tab. The
//! press follows a tenth of a second or more later, which is about what the read takes, so it
//! finds the page read.
use std::sync::Arc;
use std::task::{self, Poll, Waker};
use std::time::{Duration, Instant};

use gpui::Context;

use super::super::{Chosen, FilesChart, LastRead, LiveDashboard, Page};
use super::{Active, Job, Queue, Selection, Worker, page_wait, worker_poll};

/// How long a pointer has to rest on a tab for its page to be let go of, since every second
/// recorded meanwhile is read for two pages.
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
    /// Begins the read of `page` for `selection`, beside that of the page `chart` shows.
    fn begin(
        chart: &FilesChart,
        page: Page,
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
        let mut job = Job::take(&mut next, Arc::clone(&selection));
        job.owner = Arc::downgrade(&owner);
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
        let reads = self.files_chart_draws()
            && !self.settings.open
            && self.edit().is_none()
            && self.request.route != route;
        if !reads {
            return;
        }
        let selection = Arc::new(self.page_selection_on(route));
        let until = cx.background_executor().now() + AHEAD_MAX;
        let Some(chart) = &mut self.files_chart else {
            unreachable!("a page the files draw has files");
        };
        if chart.last_read != LastRead::Succeeded {
            return;
        }
        let mut page = chart.page.following();
        page.readers = chart.page.readers.apart();
        let plot_points = chart.window.plot_points_of(route);
        chart.ahead = Some(Ahead::begin(
            chart,
            page,
            (selection, plot_points, until),
            cx,
        ));
    }

    /// Lets go of what was read for a page whose tab the pointer left.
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
        chart.ahead = Some(Ahead::begin(chart, *finished.page, asked, cx));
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
}
