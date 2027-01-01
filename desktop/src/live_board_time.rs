//! Movement through the recording: the view the charts show, the views it came from, and the
//! steps that lead to the next one.
use gpui::Context;

use super::{LiveDashboard, Pinning};
use crate::chart_axes::TimeWindow;
use crate::hour_cycle::HourCycle;
use crate::live_hover::Target;
use crate::range_words::{Asked, asked_range};
use crate::time_range::{Range, SHORTEST_SECONDS, grown_seconds};

/// The most views back leads through.
const VIEWS_MAX: usize = 50;
/// The share of what a recording may keep that its first reading can be short of it, since it
/// deletes its oldest readings a file at a time.
const WHOLE_SHARE: u64 = 50;
/// The shortest saved recording whose whole range is made of whole minutes.
const WHOLE_MINUTES_MIN: u64 = 600;

/// What the charts show of the recording: a range that follows the newest second, or one that
/// stays with a held second.
#[derive(Clone)]
pub(super) struct View {
    range: Range,
    picked: Picked,
    pub(super) held: Option<Held>,
    /// Whether the range is the whole recording's, and grows as a young recording does.
    whole: bool,
}

/// When the user picked a view's range, since one picked while a recording fills less of it is
/// shown whole.
#[derive(Clone, Copy)]
enum Picked {
    /// As the view shows.
    Now,
    /// Before the view was left, at a second of the recording, none where the window had the range.
    Before(Option<u64>),
}

#[derive(Clone)]
pub(super) struct Held {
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
    /// Whether the user asked for the whole recording, as `View::whole` says of a view left.
    whole: bool,
}

impl View {
    /// The last `seconds`, which go on as the newest one does.
    pub(super) fn following(seconds: u64) -> Self {
        Self {
            range: Range::seconds(seconds),
            picked: Picked::Now,
            held: None,
            whole: false,
        }
    }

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
    /// Notes that the range shown is one of its own and not the whole recording's.
    pub(super) fn range_picked(&mut self) {
        self.whole = false;
    }

    /// The view that follows the newest second after `view`: that one where its range did, and
    /// otherwise the last the user followed, so letting go of a stretch goes back to what they
    /// watched, as long as it was. What either held is not to be held again.
    fn followed(&self, view: View) -> View {
        let Range::Between { first, last } = view.range else {
            return view;
        };
        let mut past = self.past.iter().rev();
        let watched = past.find(|view| !matches!(view.range, Range::Between { .. }));
        let watched = watched.cloned();
        watched.unwrap_or_else(|| View::following(followed_length(last - first + 1)))
    }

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
    pub(super) fn view(&self) -> View {
        View {
            range: self.range,
            picked: Picked::Before(self.range_picked),
            held: self.hold.as_ref().map(|hold| Held {
                target: hold.reading.target.clone(),
                pinning: self.pinning,
                last: hold.last,
            }),
            whole: self.views.whole,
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
        self.view_left(before);
    }

    /// Keeps `before`, the view the charts showed, to go back to where they show another range.
    pub(super) fn view_left(&mut self, before: View) {
        if before.range != self.range {
            self.views.left(before);
        }
    }

    /// Shows `view` and keeps nothing to go back to, which `view_visit` does.
    pub(super) fn view_show(&mut self, view: View, cx: &mut Context<Self>) {
        self.hold_let_go();
        self.request.second = None;
        self.pinning = Pinning::Unpinned;
        if let Some(held) = view.held {
            self.pinning = held.pinning;
            self.hold_target(held.target, held.last, cx);
        }
        match view.picked {
            Picked::Now => self.range_apply(view.range, cx),
            Picked::Before(picked) => self.range_replace(view.range, picked, cx),
        }
        self.views.whole = view.whole;
    }

    /// Has the page show the range that follows the newest second again, as the user left it.
    pub(super) fn view_follow(&mut self) {
        let view = self.views.followed(self.view());
        self.range = view.range;
        self.range_picked = match view.picked {
            Picked::Now => self.range_picked_second(),
            Picked::Before(picked) => picked,
        };
        self.views.whole = view.whole;
    }

    pub(super) fn view_visit(&mut self, view: View, cx: &mut Context<Self>) {
        self.range_changed_by(cx, |page, cx| page.view_show(view, cx));
    }

    /// Makes `step`, or leaves the charts as they are where it leads nowhere.
    pub(crate) fn time_move(&mut self, step: Move, cx: &mut Context<Self>) {
        if !self.time_move_leads(step) {
            return;
        }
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
    pub(crate) fn asked_window(&self) -> Option<TimeWindow> {
        let window = self.held_window();
        window.or_else(|| Some(self.laid_range().window(&self.files_anchor()?)))
    }

    /// The oldest second the charts can show: the recording's first reading, or the oldest second
    /// it keeps until the strip has read which that is.
    fn oldest_second(&self) -> Option<u64> {
        let newest = self.newest_second()?;
        let kept = newest.saturating_sub(self.range_reach_seconds() - 1);
        let read = self.strip_first().filter(|first| *first <= newest);
        Some(read.map_or(kept, |first| first.max(kept)))
    }

    /// The recording's first second, none before it was read and where the recording reaches
    /// further back than the charts can.
    pub(crate) fn recording_began(&self) -> Option<u64> {
        let kept = self
            .newest_second()?
            .saturating_sub(self.range_reach_seconds() - 1);
        self.strip_first().filter(|first| *first > kept)
    }

    /// Whether the live recording may hold a reading older than the last `seconds`. One may whose
    /// first second is unknown, or that is kept for longer than the charts reach.
    pub(crate) fn recording_reaches(&self, seconds: u64) -> bool {
        let known = self.strip_first().zip(self.files_live_second());
        self.files_reach_cut().is_some()
            || known.is_none_or(|(first, newest)| first + seconds <= newest)
    }

    /// The range the charts are laid over, which is the user's once the recording fills it.
    pub(crate) fn laid_range(&self) -> Range {
        // A hold keeps the seconds its charts had, however long the recording goes on.
        self.range_anchor()
            .map_or(self.range, |anchor| self.files_range_filled(&anchor))
    }

    /// The newest second the recording holds. While the page holds a second, its files are read
    /// only up to the range it shows, so the clock gives how far the live recording went on.
    pub(crate) fn newest_second(&self) -> Option<u64> {
        let read = self.files_newest_second();
        let held = self.hold.as_ref().map(|hold| hold.last);
        let known = read.max(held)?;
        Some(known.max(self.files_live_second().unwrap_or(known)))
    }

    /// Follows the newest second over the last `seconds`.
    pub(crate) fn follow_seconds(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.view_visit(View::following(seconds), cx);
    }

    /// Shows the `span` seconds from `first`, moved inside the recording, and follows the newest
    /// second where they reach it. A second the user picked stays picked while they hold it.
    pub(crate) fn show_seconds(&mut self, first: u64, span: u64, cx: &mut Context<Self>) {
        let held = self.view().held;
        if let Some(view) = self.view_of_seconds(first, span, held.as_ref()) {
            self.view_visit(view, cx);
        }
    }

    /// The view `show_seconds` shows from one that held `held`, none before the first reading.
    pub(super) fn view_of_seconds(
        &self,
        first: u64,
        span: u64,
        held: Option<&Held>,
    ) -> Option<View> {
        assert!(span > 0);
        let (oldest, newest) = (self.oldest_second()?, self.newest_second()?);
        let span = span.min(newest - oldest + 1);
        let first = first.clamp(oldest, newest + 1 - span);
        let last = first + span - 1;
        if last == newest {
            return Some(View::following(followed_length(span)));
        }

        let picked = held
            .filter(|held| held.pinning == Pinning::Pinned)
            .filter(|held| (first..=last).contains(&held.target.second));
        let (target, pinning) = match picked {
            Some(held) => (held.target.clone(), Pinning::Pinned),
            None => (Target::of_second(last), Pinning::Unpinned),
        };
        Some(View {
            range: Range::Between { first, last },
            picked: Picked::Now,
            held: Some(Held {
                target,
                pinning,
                last: newest,
            }),
            whole: false,
        })
    }

    /// The view of the charts `target` was picked on, where they still show the range before the
    /// one asked for last and that one does not reach it. The pick is the last thing the user did,
    /// so the charts they made it on stay.
    pub(super) fn view_picked_on(&self, target: &Target, cx: &Context<Self>) -> Option<View> {
        let window = self.pending_window()?;
        // Charts that follow the clock trail the window, which ends at the newest second.
        let shown = self
            .plots
            .oldest_beside(target.second, cx.background_executor().now())
            .map(|first| TimeWindow { first, ..window })
            .filter(|shown| shown.contains(target.second));
        let drawn = shown.unwrap_or(window);
        let asked = self.files_window_kept(self.asked_window()?);
        if asked.contains(target.second) || !drawn.contains(target.second) {
            return None;
        }

        let last = drawn.first + drawn.span - 1;
        Some(View {
            range: Range::Between {
                first: drawn.first,
                last,
            },
            picked: Picked::Now,
            held: Some(Held {
                target: target.clone(),
                pinning: Pinning::Pinned,
                last: self.live_window_last()?,
            }),
            whole: false,
        })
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
            if wanted > newest - oldest {
                self.follow_everything(cx);
            } else {
                self.follow_seconds(wanted, cx);
            }
            return;
        }
        let middle = shown.first + shown.span / 2; // floors
        self.show_seconds(middle.saturating_sub(wanted / 2), wanted, cx);
    }

    /// The range typed `words` ask for, from the recording's oldest second on.
    pub(crate) fn words_asked(&self, words: &str) -> Result<Asked, String> {
        let (Some(oldest), Some(newest)) = (self.oldest_second(), self.newest_second()) else {
            return Err("The recording holds no reading yet.".into());
        };
        let asked = asked_range(words, newest, HourCycle::current())?;
        match asked {
            Asked::Between { last: second, .. } | Asked::At(second) if second < oldest => {
                let start = crate::chart_axes::clock(oldest, true);
                let day = crate::chart_axes::date_with_zone(oldest);
                Err(format!("The recording starts at {start} on {day}."))
            }
            Asked::Between { first, last } => Ok(Asked::Between {
                first: first.max(oldest),
                last,
            }),
            Asked::Past(_) | Asked::Everything | Asked::At(_) => Ok(asked),
        }
    }

    /// Shows what `asked` names, which `words_asked` found in the recording.
    pub(crate) fn show_asked(&mut self, asked: Asked, cx: &mut Context<Self>) {
        match asked {
            Asked::Past(seconds) => self.follow_seconds(seconds, cx),
            Asked::Everything => self.follow_everything(cx),
            Asked::Between { first, last } => self.show_seconds(first, last - first + 1, cx),
            Asked::At(second) => self.show_around(second, cx),
        }
    }

    /// The range `asked` has the charts follow the newest second over, none where it names seconds
    /// of its own.
    pub(crate) fn range_followed(&self, asked: Asked) -> Option<Range> {
        match asked {
            Asked::Past(seconds) => Some(View::following(seconds).range),
            Asked::Everything => self.whole_range(),
            Asked::Between { .. } | Asked::At(_) => None,
        }
    }

    /// Follows the newest second over everything the recording holds.
    pub(crate) fn follow_everything(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.view_of_everything() {
            self.view_visit(view, cx);
        }
    }

    pub(super) fn view_of_everything(&self) -> Option<View> {
        Some(View {
            range: self.whole_range()?,
            picked: Picked::Now,
            held: None,
            whole: true,
        })
    }

    /// The range that follows the newest second over everything the recording holds. One whose
    /// first reading is almost as old as it keeps any is the range it keeps, which grows no more.
    fn whole_range(&self) -> Option<Range> {
        let whole = self.whole_recording()?.span;
        let kept = self.range_reach_seconds();
        let missing = kept.saturating_sub(whole);
        if missing <= kept / WHOLE_SHARE {
            return Some(Range::seconds(kept));
        }
        if self.files_live_second().is_some() {
            return Some(Range::seconds(grown_seconds(whole).min(kept)));
        }
        if whole < WHOLE_MINUTES_MIN {
            return Some(Range::seconds(whole));
        }
        // The other pages name a range by its minutes.
        Some(Range::seconds(whole.div_ceil(60) * 60))
    }

    /// Lets the whole recording's range grow with it, before its first second leaves the charts.
    pub(super) fn whole_fit(&mut self, cx: &mut Context<Self>) {
        if !self.shows_everything() || self.drag.is_some() || !self.board_shown() {
            return;
        }
        if let Some(range) = self.whole_range().filter(|range| *range != self.range) {
            self.range_lay(range, cx);
        }
    }

    /// Whether the charts follow the newest second over everything the recording holds.
    pub(crate) fn shows_everything(&self) -> bool {
        self.views.whole && !self.holds_second()
    }

    /// The seconds the charts can show, from the oldest to the newest.
    pub(crate) fn whole_recording(&self) -> Option<TimeWindow> {
        let first = self.oldest_second()?;
        Some(TimeWindow {
            first,
            span: self.newest_second()? - first + 1,
        })
    }

    /// Picks `second`, with as many seconds around it as the range the charts show has.
    fn show_around(&mut self, second: u64, cx: &mut Context<Self>) {
        let (Some(oldest), Some(newest)) = (self.oldest_second(), self.newest_second()) else {
            return;
        };
        // The recording lets its oldest second go while the list stands open.
        let second = second.clamp(oldest, newest);
        // A recording that has just gone on fills less of it, and one from before that all.
        let length = self.range.seconds_followed();
        let length = length.or_else(|| self.view_window().map(|window| window.span));
        let span = length.map_or(1, |seconds| seconds.min(newest - oldest + 1));
        let first = second
            .saturating_sub(span / 2)
            .clamp(oldest, newest + 1 - span);
        self.view_visit(
            View {
                range: Range::Between {
                    first,
                    last: first + span - 1,
                },
                picked: Picked::Now,
                held: Some(Held {
                    target: Target::of_second(second),
                    pinning: Pinning::Pinned,
                    last: newest,
                }),
                whole: false,
            },
            cx,
        );
    }

    /// Holds `second` of the live recording, which the user picked outside the window. The charts
    /// keep a stretch that holds it, and otherwise go back to the range that follows the newest
    /// second.
    pub(crate) fn show_second(&mut self, second: u64, cx: &mut Context<Self>) {
        let view = match self.range {
            Range::Between { first, last } if (first..=last).contains(&second) => self.view(),
            _ => self.views.followed(self.view()),
        };
        // From the clock, since a page that was hidden or just opened has yet to read that far.
        let newest = self.files_live_second().unwrap_or(second);
        let held = Some(Held {
            target: Target::of_second(second),
            pinning: Pinning::Pinned,
            last: newest.max(second),
        });
        self.view_visit(View { held, ..view }, cx);
    }

    /// Whether `step` leads anywhere from here. It leads nowhere on a page that shows no range.
    pub(crate) fn time_move_leads(&self, step: Move) -> bool {
        if !self.board_follows_range() {
            return false;
        }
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

/// The length a range takes when `span` seconds are moved to the newest second, which it then
/// follows: whole minutes from two on, since a pointer places no end to the second and the length
/// names the range.
pub(super) fn followed_length(span: u64) -> u64 {
    if span < 120 {
        return span;
    }
    (span + 30) / 60 * 60 // rounds to the nearest minute
}
