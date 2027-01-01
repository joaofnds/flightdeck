//! Where the right edge of the charts stands in time. It trails the clock by enough for every
//! reading left of it to be in the files and for no later one to change what is drawn there, so
//! where a chart stands follows from the clock alone. A reading that comes late, a menu that
//! opens or a frame the window skips therefore cannot stop or shift a chart. What comes later than
//! the trail allows is missing at the edge until it is there, and the chart moves on meanwhile.
use std::ops::Range;
use std::time::{Duration, Instant};

use num_traits::ToPrimitive;

/// The time a chart shows, whose right edge may stand within a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Axis {
    /// The wall clock at the right edge, in seconds.
    pub right: f64,
    pub span: u64,
}

impl Axis {
    pub(crate) fn left(self) -> f64 {
        self.right - seconds_f64(self.span)
    }

    /// How far across the chart the wall clock reads `second`, from 0 at its left edge to 1 at its
    /// right one.
    pub(crate) fn fraction_at(self, second: f64) -> f32 {
        let fraction = (second - self.left()) / seconds_f64(self.span);
        fraction.to_f32().unwrap_or(f32::MAX)
    }

    /// Where the middle of `second` stands across the chart, none where the chart shows none of
    /// that second. One that an edge cuts stands at the middle of the part in view.
    pub(crate) fn fraction_of(self, second: u64) -> Option<f32> {
        let start = seconds_f64(second).max(self.left());
        let end = (seconds_f64(second) + 1.0).min(self.right);
        (start < end).then(|| self.fraction_at(f64::midpoint(start, end)))
    }

    /// Where a mark at `second` stands across the chart: at the right edge for one the chart is
    /// yet to draw, and none for one before its left edge.
    pub(crate) fn mark_of(self, second: u64) -> Option<f32> {
        self.fraction_of(second)
            .or_else(|| self.mark_at(seconds_f64(second)))
    }

    /// As `mark_of`, for a mark where the wall clock reads `second`.
    pub(crate) fn mark_at(self, second: f64) -> Option<f32> {
        let fraction = self.fraction_at(second);
        (fraction >= 0.0).then(|| fraction.min(1.0))
    }

    /// What the wall clock reads at `fraction` of the chart's width, in seconds.
    pub(crate) fn time_at(self, fraction: f32) -> f64 {
        self.left() + f64::from(fraction) * seconds_f64(self.span)
    }

    /// The second at `fraction` of the chart's width, none outside the chart.
    pub(crate) fn second_at(self, fraction: f32) -> Option<u64> {
        if !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        // The right edge belongs to the last second in view.
        let last = self.right.ceil() - 1.0;
        self.time_at(fraction).floor().min(last).to_u64()
    }

    /// How many seconds pass before the next second reaches `fraction` of the chart's width.
    pub(crate) fn until_next(self, fraction: f32) -> f64 {
        let second = self.time_at(fraction);
        second.floor() + 1.0 - second
    }
}

/// How long the edge takes to make up for the time it stood still.
const CATCH_UP_SECONDS: f64 = 0.4;
/// How far the edge goes on past the last readings. Past it they have stopped rather than come
/// late, and a chart that went on would only empty itself of the last ones.
const LATE_SECONDS_MAX: f64 = 5.0;
/// How far the wall clock may part from the one the edge moves by before the edge follows it. It
/// is under a pixel of a minute, and each reading of the two clocks parts them by a little.
const DRIFT_SECONDS_MAX: f64 = 0.05;
/// How far two places of the edge may lie apart and be the same, which is what rounding leaves.
pub(crate) const SAME_SECONDS_MAX: f64 = 1e-6;

/// What charts ask of the edge they share.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Asked {
    /// How far the edge stands behind the clock.
    pub trail_seconds: f64,
    /// The wall second no chart can draw past yet.
    pub end: f64,
    /// The wall second from which every chart has its line. One that shows time before it leaves
    /// that blank until it is read, rather than stand ahead of the clock.
    pub first: f64,
}

/// The way of the edge through time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Course {
    asked: Asked,
    span: u64,
    /// An instant and where the edge stands then, but for what it has to catch up and where it
    /// waits.
    line: (Instant, f64),
    /// How far off that line the edge stood at an instant, which it makes up from then on.
    off: Option<(Instant, f64)>,
}

impl Course {
    /// The course of an edge that stood at `stood` until `now`, when the wall clock reads `wall`
    /// seconds, for a chart of `span` seconds. It catches up from there where the chart has the
    /// readings of all the way, and otherwise is where the clock has it at once.
    pub(crate) fn from(
        stood: Option<f64>,
        (now, wall): (Instant, f64),
        (span, asked): (u64, Asked),
    ) -> Self {
        let fresh = Self {
            asked,
            span,
            line: (now, wall - asked.trail_seconds),
            off: None,
        };
        fresh.caught_up_from(stood, now)
    }

    /// The course of an edge whose course was `self`, at `now` and with what the charts ask then.
    pub(crate) fn follow(self, (now, wall): (Instant, f64), (span, asked): (u64, Asked)) -> Self {
        let trails = |asked: Asked| asked.trail_seconds.to_bits();
        // Another trail comes with other points, so there is no move to follow.
        if self.span != span || trails(self.asked) != trails(asked) {
            return Self::from(None, (now, wall), (span, asked));
        }

        let line = (now, wall - asked.trail_seconds);
        let drift = line.1 - self.on_line(now);
        let next = Self {
            asked,
            line: if drift.abs() < DRIFT_SECONDS_MAX {
                self.line
            } else {
                line
            },
            off: self.off.filter(|off| Self::off_line(*off, now) != 0.0),
            ..self
        };
        let stood = self.right(now);
        if (next.right(now) - stood).abs() < SAME_SECONDS_MAX {
            return next;
        }
        next.caught_up_from(Some(stood), now)
    }

    fn caught_up_from(self, stood: Option<f64>, now: Instant) -> Self {
        // A chart that slid from outside its readings would show a stretch without any.
        let read = self.asked.first + seconds_f64(self.span) - SAME_SECONDS_MAX
            ..=self.waits_at() + SAME_SECONDS_MAX;
        let stood = stood.filter(|stood| read.contains(stood));
        let off = stood.map(|stood| self.on_line(now).min(self.waits_at()) - stood);
        Self {
            off: off.map(|off| (now, off)),
            ..self
        }
    }

    /// Where the edge stands at `now`.
    pub(crate) fn right(&self, now: Instant) -> f64 {
        let off = self.off.map_or(0.0, |off| Self::off_line(off, now));
        (self.on_line(now).min(self.waits_at()) - off).min(self.waits_at())
    }

    /// Where the edge waits for the next reading.
    fn waits_at(&self) -> f64 {
        self.asked.end + LATE_SECONDS_MAX
    }

    pub(crate) const fn asked(&self) -> Asked {
        self.asked
    }

    fn on_line(&self, now: Instant) -> f64 {
        let (at, right) = self.line;
        right + now.saturating_duration_since(at).as_secs_f64()
            - at.saturating_duration_since(now).as_secs_f64()
    }

    /// What is left at `now` of being `off` the line.
    fn off_line((since, off): (Instant, f64), now: Instant) -> f64 {
        let progress = now.saturating_duration_since(since).as_secs_f64() / catch_up_seconds(off);
        if progress >= 1.0 {
            return 0.0;
        }
        off * (1.0 - progress * progress * (3.0 - 2.0 * progress))
    }

    /// Whether the edge is making up for time at `now`, and so moves by less even steps.
    fn catching_up(&self, now: Instant) -> bool {
        self.off.is_some_and(|off| Self::off_line(off, now) != 0.0)
    }
}

/// How long the edge takes to be back on its line from `off` it. An edge ahead of its line slows
/// down and never runs back.
fn catch_up_seconds(off: f64) -> f64 {
    if off < 0.0 {
        CATCH_UP_SECONDS.max(-3.0 * off)
    } else {
        CATCH_UP_SECONDS
    }
}

/// The most steps a second a chart moves in. Each has macOS put the window together again, whose
/// cost grows with them.
const STEPS_PER_SECOND_MAX: f64 = 30.0;
/// The most steps of one way, more than the edge takes before the next reading is due.
const STEPS_MAX: usize = 512;
/// How long a step takes while the edge makes up for time.
const STEP_CATCHING_UP: Duration = Duration::from_millis(16);

/// How often the charts of a page step, all at the same instants, so macOS puts the window
/// together once for all of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pace {
    steps_per_second: f64,
}

impl Pace {
    /// The pace at which a chart of `pixels_per_second` moves whole pixels, each step as far as
    /// the one before.
    pub(crate) fn of(pixels_per_second: f64) -> Self {
        assert!(pixels_per_second > 0.0);
        let pixels = (pixels_per_second / STEPS_PER_SECOND_MAX).ceil();
        Self {
            steps_per_second: pixels_per_second / pixels,
        }
    }

    pub(crate) fn step_seconds(self) -> f64 {
        1.0 / self.steps_per_second
    }

    /// `seconds`, or the least time past them that is a whole number of steps.
    pub(crate) fn whole(self, seconds: f64) -> f64 {
        (seconds * self.steps_per_second - 1e-6).ceil() / self.steps_per_second
    }

    /// Where the edge last stepped to when it stands at `right`.
    pub(crate) fn step(self, right: f64) -> f64 {
        // A step the edge has just reached counts, however the division rounded.
        (right * self.steps_per_second + 1e-6).floor() / self.steps_per_second
    }
}

/// The steps the edge takes from an instant on, each with the seconds until it and where the edge
/// then stands. The last lasts.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Way {
    pub from: Instant,
    pub steps: Vec<(f64, f64)>,
}

impl Way {
    pub(crate) fn of(course: &Course, pace: Pace, now: Instant) -> Self {
        let mut steps = Vec::new();
        let mut at = now;
        let mut last = f64::NEG_INFINITY;
        while steps.len() < STEPS_MAX {
            let right = course.right(at);
            let step = pace.step(right);
            if step > last {
                steps.push((at.duration_since(now).as_secs_f64(), step));
                last = step;
            }
            if course.catching_up(at) {
                at += STEP_CATCHING_UP;
                continue;
            }
            if right >= course.waits_at() {
                break;
            }
            let next = step + pace.step_seconds();
            // A hair past the step, so rounding never finds the one before it there.
            at += Duration::from_secs_f64((next - right).max(0.0) + 1e-5);
        }
        assert!(!steps.is_empty());
        Self { from: now, steps }
    }

    /// The way of an edge that stays at `right`.
    pub(crate) fn still(right: f64, now: Instant) -> Self {
        Self {
            from: now,
            steps: vec![(0.0, right)],
        }
    }

    /// Where the edge stands at `now`.
    pub(crate) fn at(&self, now: Instant) -> f64 {
        let passed = now.saturating_duration_since(self.from).as_secs_f64();
        let taken = self
            .steps
            .partition_point(|(seconds, _)| *seconds <= passed);
        self.steps[taken.saturating_sub(1)].1
    }

    /// From where the edge first stands to where it last does.
    pub(crate) fn reach(&self) -> Range<f64> {
        self.steps[0].1..self.steps[self.steps.len() - 1].1
    }
}

pub(crate) fn seconds_f64(seconds: u64) -> f64 {
    let Some(seconds) = seconds.to_f64() else {
        unreachable!("every second count converts to a float");
    };
    seconds
}

#[cfg(test)]
#[path = "live_plot_time_tests.rs"]
mod tests;
