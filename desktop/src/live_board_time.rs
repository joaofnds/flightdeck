//! Movement through the recording: the view the charts show, the views it came from, and the
//! steps that lead to the next one.
use gpui::Context;

use super::{LiveDashboard, Pinning};
use crate::chart_axes::TimeWindow;
use crate::live_hover::Target;
use crate::range_words::{Asked, asked_range};
use crate::time_range::{Range, SHORTEST_SECONDS};

/// The most views back leads through.
const VIEWS_MAX: usize = 50;

/// What the charts show of the recording: a range that follows the newest second, or one that
/// stays with a held second.
#[derive(Clone)]
struct View {
    range: Range,
    held: Option<Held>,
}

#[derive(Clone)]
struct Held {
    target: Target,
    pinning: Pinning,
    /// The last second the charts reached when the hold began.
    last: u64,
}

/// The views the user left, each oldest first.
#[derive(Default)]
pub(crate) struct ViewHistory {
    past: Vec<View>,
    /// The views back returned from, the one forward shows next at the end.
    future: Vec<View>,
}

impl View {
    /// Whether the recording still holds what the view showed.
    fn kept(&self, oldest: u64) -> bool {
        let last = match (self.range, &self.held) {
            (Range::Between { last, .. }, _) => last,
            (_, Some(held)) => held.last,
            (_, None) => return true,
        };
        last >= oldest
    }
}

impl ViewHistory {
    fn left(&mut self, view: View) {
        self.future.clear();
        if self.past.len() == VIEWS_MAX {
            self.past.remove(0);
        }
        self.past.push(view);
        assert!(self.past.len() <= VIEWS_MAX);
    }

    /// Leaves out the views of seconds older than `oldest`, which the recording deleted.
    fn forget_before(&mut self, oldest: u64) {
        self.past.retain(|view| view.kept(oldest));
        self.future.retain(|view| view.kept(oldest));
    }
}

/// One press of a time control: to a view the user left, along the recording, or to a shorter or
/// longer range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    Back,
    Forward,
    Earlier,
    Later,
    Narrower,
    Wider,
}

#[cfg(feature = "automation")]
impl Move {
    pub(crate) const ALL: [Self; 6] = [
        Self::Back,
        Self::Forward,
        Self::Earlier,
        Self::Later,
        Self::Narrower,
        Self::Wider,
    ];

    /// The word a command names the move by.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Earlier => "earlier",
            Self::Later => "later",
            Self::Narrower => "narrower",
            Self::Wider => "wider",
        }
    }
}

impl LiveDashboard {
    fn view(&self) -> View {
        View {
            range: self.range,
            held: self.hold.as_ref().map(|hold| Held {
                target: hold.reading.target.clone(),
                pinning: self.pinning,
                last: hold.last,
            }),
        }
    }

    /// Runs `change`, and keeps the view it leaves to go back to where it shows another range.
    /// Every change of the range the user makes runs in one, so one press goes back over it.
    pub(crate) fn range_changed_by(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let before = self.view();
        change(self, cx);
        if before.range != self.range {
            self.views.left(before);
        }
    }

    fn view_show(&mut self, view: View, cx: &mut Context<Self>) {
        self.hold_let_go();
        self.request.second = None;
        self.pinning = Pinning::Unpinned;
        if let Some(held) = view.held {
            self.pinning = held.pinning;
            self.hold_target(held.target, held.last, cx);
        }
        self.range_apply(view.range, cx);
    }

    fn view_visit(&mut self, view: View, cx: &mut Context<Self>) {
        self.range_changed_by(cx, |page, cx| page.view_show(view, cx));
    }

    /// Makes `step`, or leaves the charts as they are where it leads nowhere.
    pub(crate) fn time_move(&mut self, step: Move, cx: &mut Context<Self>) {
        match step {
            Move::Back => {
                self.time_move_forget();
                if let Some(view) = self.views.past.pop() {
                    self.views.future.push(self.view());
                    self.view_show(view, cx);
                }
            }
            Move::Forward => {
                self.time_move_forget();
                if let Some(view) = self.views.future.pop() {
                    self.views.past.push(self.view());
                    self.view_show(view, cx);
                }
            }
            Move::Earlier | Move::Later | Move::Narrower | Move::Wider => {
                self.time_move_range(step, cx);
            }
        }
        assert!(self.views.past.len() + self.views.future.len() <= VIEWS_MAX);
    }

    /// Leaves out the views whose seconds the recording deleted since.
    fn time_move_forget(&mut self) {
        if let Some(oldest) = self.oldest_second() {
            self.views.forget_before(oldest);
        }
    }

    /// The seconds the user asked for last, which the charts still show the ones before while the
    /// files are read for them, so two quick steps move twice.
    fn asked_window(&self) -> Option<TimeWindow> {
        let window = self.held_window();
        window.or_else(|| Some(self.range.window(&self.files_anchor()?)))
    }

    /// The oldest second the charts can show.
    fn oldest_second(&self) -> Option<u64> {
        let newest = self.newest_second()?;
        Some(newest.saturating_sub(self.range_reach_seconds() - 1))
    }

    /// The newest second the recording holds. While the page holds a second, its files are read
    /// only up to the range it shows, so the clock gives how far the live recording went on.
    fn newest_second(&self) -> Option<u64> {
        let read = self.files_newest_second();
        let held = self.hold.as_ref().map(|hold| hold.last);
        let known = read.max(held)?;
        Some(known.max(self.files_live_second().unwrap_or(known)))
    }

    /// Follows the newest second over the last `seconds`.
    pub(crate) fn follow_seconds(&mut self, seconds: u64, cx: &mut Context<Self>) {
        let range = Range::seconds(seconds);
        self.view_visit(View { range, held: None }, cx);
    }

    /// Shows the `span` seconds from `first`, moved inside the recording, and follows the newest
    /// second where they reach it. A second the user picked stays picked while they hold it.
    pub(crate) fn show_seconds(&mut self, first: u64, span: u64, cx: &mut Context<Self>) {
        assert!(span > 0);
        let (Some(oldest), Some(newest)) = (self.oldest_second(), self.newest_second()) else {
            return;
        };
        let span = span.min(newest - oldest + 1);
        let first = first.clamp(oldest, newest + 1 - span);
        let last = first + span - 1;
        if last == newest {
            self.follow_seconds(span, cx);
            return;
        }

        let picked = self
            .hold
            .as_ref()
            .filter(|_| self.pinning == Pinning::Pinned)
            .map(|hold| hold.reading.target.clone())
            .filter(|target| (first..=last).contains(&target.second));
        let held = match picked {
            Some(target) => Held {
                target,
                pinning: Pinning::Pinned,
                last: newest,
            },
            None => Held {
                target: Target::of_second(last),
                pinning: Pinning::Unpinned,
                last: newest,
            },
        };
        let range = Range::Between { first, last };
        self.view_visit(
            View {
                range,
                held: Some(held),
            },
            cx,
        );
    }

    /// Moves the range by half its length, or halves or doubles it. A range that follows the
    /// newest second follows it at its new length, and an older one keeps its middle.
    fn time_move_range(&mut self, step: Move, cx: &mut Context<Self>) {
        let Some(shown) = self.asked_window() else {
            return;
        };
        let TimeWindow { first, span } = shown;
        let half = span.div_ceil(2);
        match step {
            Move::Earlier => self.show_seconds(first.saturating_sub(half), span, cx),
            Move::Later => {
                let first = first.saturating_add(half);
                self.show_seconds(self.following_first(first, span), span, cx);
            }
            Move::Narrower => {
                self.zoom_range(shown, half.max(SHORTEST_SECONDS).min(span), cx);
            }
            Move::Wider => self.zoom_range(shown, span.saturating_mul(2), cx),
            Move::Back | Move::Forward => unreachable!("a view the user left has its own range"),
        }
    }

    /// The first of the `span` seconds from `first`, or of the newest `span` seconds where those
    /// end almost there, since the newest second moved on while the user moved towards it.
    pub(crate) fn following_first(&self, first: u64, span: u64) -> u64 {
        let Some(newest) = self.newest_second() else {
            return first;
        };
        let near = span / 20 + 2;
        if first.saturating_add(span + near) > newest {
            return newest.saturating_sub(span - 1);
        }
        first
    }

    fn zoom_range(&mut self, shown: TimeWindow, wanted: u64, cx: &mut Context<Self>) {
        if !self.holds_second() {
            let (Some(oldest), Some(newest)) = (self.oldest_second(), self.newest_second()) else {
                return;
            };
            self.follow_seconds(wanted.min(newest - oldest + 1), cx);
            return;
        }
        let middle = shown.first + shown.span / 2; // floors
        self.show_seconds(middle.saturating_sub(wanted / 2), wanted, cx);
    }

    /// Shows what `words` ask for, or says why it cannot.
    pub(crate) fn show_words(&mut self, words: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let (Some(oldest), Some(newest)) = (self.oldest_second(), self.newest_second()) else {
            return Err("The recording holds no reading yet.".into());
        };
        let before = |second| {
            if second < oldest {
                let start = crate::chart_axes::clock(oldest, true);
                let day = crate::chart_axes::date_with_zone(oldest);
                return Err(format!("The recording starts at {start} on {day}."));
            }
            Ok(())
        };
        match asked_range(words, newest)? {
            Asked::Past(seconds) => self.follow_seconds(seconds, cx),
            Asked::Everything => self.follow_everything(cx),
            Asked::Between { first, last } => {
                before(last)?;
                let first = first.max(oldest);
                self.show_seconds(first, last - first + 1, cx);
            }
            Asked::At(second) => {
                before(second)?;
                self.show_around(second, (oldest, newest), cx);
            }
        }
        Ok(())
    }

    /// Follows the newest second over everything the recording holds.
    pub(crate) fn follow_everything(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.whole_recording() else {
            return;
        };
        self.follow_seconds(window.span, cx);
    }

    /// Whether the charts follow the newest second over everything the recording holds.
    pub(crate) fn shows_everything(&self) -> bool {
        let Some(whole) = self.whole_recording() else {
            return false;
        };
        match self.range.shown(self.range_reach_seconds()) {
            Range::Last(seconds) => !self.holds_second() && seconds >= whole.span,
            Range::History | Range::Between { .. } => false,
        }
    }

    /// The seconds the charts can show, from the oldest to the newest.
    pub(crate) fn whole_recording(&self) -> Option<TimeWindow> {
        let first = self.oldest_second()?;
        Some(TimeWindow {
            first,
            span: self.newest_second()? - first + 1,
        })
    }

    /// Picks `second`, with as many seconds around it as the charts show now.
    fn show_around(&mut self, second: u64, (oldest, newest): (u64, u64), cx: &mut Context<Self>) {
        assert!(oldest <= second);
        assert!(second <= newest);
        let span = self
            .view_window()
            .map_or(1, |window| window.span.min(newest - oldest + 1));
        let first = second
            .saturating_sub(span / 2)
            .clamp(oldest, newest + 1 - span);
        self.view_visit(
            View {
                range: Range::Between {
                    first,
                    last: first + span - 1,
                },
                held: Some(Held {
                    target: Target::of_second(second),
                    pinning: Pinning::Pinned,
                    last: newest,
                }),
            },
            cx,
        );
    }

    /// Whether `step` leads anywhere from here.
    pub(crate) fn time_move_leads(&self, step: Move) -> bool {
        let shown = self.asked_window();
        match step {
            Move::Back => !self.views.past.is_empty(),
            Move::Forward => !self.views.future.is_empty(),
            Move::Earlier => (shown.zip(self.whole_recording()))
                .is_some_and(|(shown, whole)| shown.first > whole.first),
            Move::Later => shown.is_some() && self.holds_second(),
            Move::Narrower => shown.is_some_and(|shown| shown.span > SHORTEST_SECONDS),
            Move::Wider => (shown.zip(self.whole_recording()))
                .is_some_and(|(shown, whole)| shown.span < whole.span),
        }
    }
}
