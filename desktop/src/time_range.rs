//! The stretch of time the charts show: the whole loaded history, the last few minutes, or a
//! stretch the reader selected on a chart.

use num_traits::ToPrimitive;

use recording_files::retention::RetentionPeriod;

use crate::chart_axes::TimeWindow;
use crate::data::Panel;

/// The seconds the default range shows.
pub const HISTORY_SECONDS: u64 = 900;
/// The seconds a page's range reaches where the files name no retention period, an hour.
pub const LOADED_SECONDS: u64 = 3_600;
const _: () = assert!(HISTORY_SECONDS < LOADED_SECONDS);
/// By how much a range that holds a growing recording grows at once, each from where the recording
/// is twice as long. Each length it takes is one a user would pick.
const GROWTH_SECONDS: [u64; 14] = [
    15, 30, 60, 120, 300, 600, 900, 1_800, 3_600, 7_200, 10_800, 21_600, 43_200, 86_400,
];
/// How far beyond the plot a reading may sit and still be painted, as a share of its width.
const EDGE: f32 = 0.001;
const HOUR_SECONDS: u64 = 3600;
const DAY_SECONDS: u64 = 86_400;
/// The longest a range that is no whole minutes is named by its seconds alone.
const LONGEST_IN_SECONDS: u64 = 90;
/// The longest a range that is no whole hours is named by its minutes, an hour and a half.
const LONGEST_IN_MINUTES: u64 = 5400;
/// The shortest stretch a selection can make, so a stray drag cannot zoom into nothing.
pub const SHORTEST_SECONDS: u64 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Range {
    /// The 900 seconds of full detail around the selected second.
    #[default]
    History,
    /// This many seconds around the selected second, which move on as it does.
    Last(u64),
    /// A stretch of seconds that stays where it is while the selected second moves on.
    Between { first: u64, last: u64 },
}

/// The seconds a range is laid against: the selected second, and the last second the page
/// holds readings of, which runs past the selected second where the recording holds later
/// seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub selected: u64,
    pub context_last: u64,
    /// How many seconds up to `context_last` a range may show: the default hour, or
    /// the recording's retention period up to the window's limit.
    pub reach_seconds: u64,
}

impl Anchor {
    /// The oldest wall second reachable without checking for a retained reading.
    pub(crate) fn reach_first(&self) -> u64 {
        assert!(self.reach_seconds > 0);
        self.context_last.saturating_sub(self.reach_seconds - 1)
    }
}

/// How long `seconds` are, in the units a person would give them.
pub(crate) fn length_words(seconds: u64) -> String {
    match seconds {
        60 => "1 minute".into(),
        HOUR_SECONDS => "1 hour".into(),
        DAY_SECONDS => "1 day".into(),
        seconds if seconds % DAY_SECONDS == 0 => {
            format!("{} days", seconds / DAY_SECONDS)
        }
        seconds if seconds > HOUR_SECONDS && seconds % HOUR_SECONDS == 0 => {
            format!("{} hours", seconds / HOUR_SECONDS)
        }
        // Dragging along the recording gives lengths such as 6,508 seconds, which nobody
        // reads as a time. One of hours rounds down to the minute.
        seconds if seconds > LONGEST_IN_MINUTES => {
            let minutes = seconds % HOUR_SECONDS / 60;
            format!("{} h {minutes} min", seconds / HOUR_SECONDS)
        }
        seconds if seconds % 60 == 0 => format!("{} minutes", seconds / 60),
        seconds if seconds > LONGEST_IN_SECONDS => {
            format!("{} min {} s", seconds / 60, seconds % 60)
        }
        seconds => format!("{seconds} seconds"),
    }
}

impl Range {
    /// The selection a drag from one second to another makes, or none when it is too short.
    #[must_use]
    pub fn selection(from: u64, to: u64) -> Option<Self> {
        let first = from.min(to);
        let last = from.max(to);
        if last - first + 1 < SHORTEST_SECONDS {
            return None;
        }

        Some(Self::Between { first, last })
    }

    /// The last `minutes` minutes, held to the longest a recording keeps. The default history is
    /// the range of its own length. A page shows as much of it as it reaches back.
    #[must_use]
    pub fn minutes(minutes: u64) -> Self {
        Self::seconds(minutes.saturating_mul(60))
    }

    /// The last `seconds` seconds, held to the longest a recording keeps, the default history
    /// where they are as long as it.
    pub(crate) fn seconds(seconds: u64) -> Self {
        if seconds == HISTORY_SECONDS {
            return Self::History;
        }

        Self::Last(seconds.min(RetentionPeriod::SECONDS_MAX))
    }

    /// A duration follows the next recording, an absolute selection belongs
    /// only to the recording where the user dragged it.
    pub(crate) fn for_another_recording(self) -> Self {
        match self {
            Self::Between { .. } => Self::History,
            duration => duration,
        }
    }

    /// The range a page that reaches back `reach_seconds` shows of this one: as much of the last
    /// seconds as it reaches back.
    #[must_use]
    pub fn shown(self, reach_seconds: u64) -> Self {
        match self {
            Self::Last(seconds) => Self::seconds(seconds.min(reach_seconds)),
            Self::History => Self::seconds(HISTORY_SECONDS.min(reach_seconds)),
            Self::Between { .. } => self,
        }
    }

    /// How many seconds up to the newest the range follows, none where it stays where it is.
    pub(crate) const fn seconds_followed(self) -> Option<u64> {
        match self {
            Self::History => Some(HISTORY_SECONDS),
            Self::Last(seconds) => Some(seconds),
            Self::Between { .. } => None,
        }
    }

    /// About as much of the range as `recorded` seconds can fill, so that they are not a sliver at
    /// the edge of an empty chart. A stretch of the past stays as it is.
    pub(crate) fn filled(self, recorded: u64) -> Self {
        self.seconds_followed().map_or(self, |seconds| {
            Self::seconds(grown_seconds(recorded).min(seconds))
        })
    }

    /// How the picker names the range on the day of `today`, as much of it as the page reaches
    /// back.
    #[must_use]
    pub fn label(self, anchor: &Anchor, today: u64) -> String {
        let name = self.length_label(anchor, today);
        match self {
            // One of a length needs no count, as the choices of ranges name it too.
            Self::History | Self::Last(_) => {
                let one = name.strip_prefix("1 ").filter(|unit| !unit.contains(' '));
                format!("Last {}", one.unwrap_or(&name))
            }
            Self::Between { .. } => name,
        }
    }

    /// The name of the range where its end is not the newest second, so it says how long the
    /// range is and not when.
    #[must_use]
    pub fn length_label(self, anchor: &Anchor, today: u64) -> String {
        match self.shown(anchor.reach_seconds) {
            Self::History => "15 minutes".into(),
            Self::Last(seconds) => length_words(seconds),
            Self::Between { .. } => {
                crate::chart_axes::span_text(&self.window(anchor).seconds(), today)
            }
        }
    }

    /// The seconds the range covers, clipped to what the page holds.
    #[must_use]
    pub fn window(self, anchor: &Anchor) -> TimeWindow {
        assert!(anchor.selected <= anchor.context_last);
        let history = window_around(anchor, HISTORY_SECONDS.min(anchor.reach_seconds));
        let reach_first = anchor.reach_first();
        let (first, last) = match self {
            Self::History => return history,
            Self::Last(seconds) => {
                let around = window_around(anchor, seconds);
                (around.first, around.first + around.span - 1)
            }
            Self::Between { first, last } => (first, last.min(anchor.context_last)),
        };
        // A hold can predate the usual wall window after a clock change.
        // Keep its explicit interval, still bounded by the recording's reach.
        let first = if anchor.selected < reach_first {
            first.max(last.saturating_sub(anchor.reach_seconds - 1))
        } else {
            first.max(reach_first)
        };
        if last < first {
            return history;
        }

        TimeWindow {
            first,
            span: last - first + 1,
        }
    }
}

impl Range {
    /// The seconds the range covers while the page holds the selected second over charts drawn
    /// up to `anchor.context_last`: those that end there where they hold the selected second, so
    /// the charts stay as they were drawn, and otherwise those around it, moved later where they
    /// would start before the oldest second the page reaches, so the range keeps its length.
    #[must_use]
    pub fn held_window(self, anchor: &Anchor) -> TimeWindow {
        assert!(anchor.selected <= anchor.context_last);
        let drawn = self.window(&Anchor {
            selected: anchor.context_last,
            ..*anchor
        });
        if drawn.first <= anchor.selected {
            return drawn;
        }
        let seconds = match self.shown(anchor.reach_seconds) {
            Self::History => HISTORY_SECONDS,
            Self::Last(seconds) => seconds,
            Self::Between { .. } => return self.window(anchor),
        };

        let reach_first = anchor.reach_first().min(anchor.selected);
        let first = window_around(anchor, seconds).first.max(reach_first);
        let last = first
            .saturating_add(seconds.saturating_sub(1))
            .min(anchor.context_last);

        TimeWindow {
            first,
            span: last - first + 1,
        }
    }
}

/// How long a range is that holds the `recorded` seconds of a recording that goes on. It leaves
/// room for those to come, since a chart drawn to a new scale each minute looks as if it shrank by
/// itself.
pub(crate) fn grown_seconds(recorded: u64) -> u64 {
    let step = GROWTH_SECONDS
        .into_iter()
        .rfind(|step| step * 2 <= recorded)
        .unwrap_or(GROWTH_SECONDS[0]);
    recorded.max(1).div_ceil(step).saturating_mul(step)
}

/// The `seconds` around the selected second, which end at it while it is the newest the page
/// holds, and hold it at their middle once the page holds half as many after it, so a step past
/// the selected second stays in view.
fn window_around(anchor: &Anchor, seconds: u64) -> TimeWindow {
    // The half floors, so an odd count holds one more second before the selection than after.
    let after = anchor.selected.saturating_add(seconds / 2);
    let last = after.min(anchor.context_last);
    let first = last.saturating_sub(seconds.saturating_sub(1));

    TimeWindow {
        first,
        span: last - first + 1,
    }
}

/// Re-expresses where `panel` places its readings so `view` spans its whole width. Readings
/// outside the view stay in the panel, beyond the 0 to 1 the plot draws, so every index keeps
/// naming the observation it named. A panel with no clock keeps its own axis.
pub fn zoom(panel: &mut Panel, view: TimeWindow) {
    assert!(view.span > 0);
    let Some(from) = panel.window else {
        return;
    };
    let Some(positions) = panel.positions.as_mut() else {
        return;
    };
    let (Some(shift), Some(from_span), Some(view_span)) = (
        seconds_between(from.first, view.first),
        from.span.to_f32(),
        view.span.to_f32(),
    ) else {
        return;
    };
    for position in positions.iter_mut() {
        *position = (*position * from_span + shift) / view_span;
    }
    panel.window = Some(view);
}

/// Whether a reading at `position` is one the plot paints, a hair beyond an edge included.
#[must_use]
pub fn on_plot(position: f32) -> bool {
    (-EDGE..=1.0 + EDGE).contains(&position)
}

/// Seconds from `to` to `from`, negative when `from` is earlier.
fn seconds_between(from: u64, to: u64) -> Option<f32> {
    let apart = from.abs_diff(to).to_f32()?;

    Some(if from < to { -apart } else { apart })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lays a range against `second` as the newest second the page holds and the selected one,
    /// on a page that reaches back the default hour.
    fn newest(second: u64) -> Anchor {
        newest_reaching(second, LOADED_SECONDS)
    }

    /// The name of `range` on the day of the newest second.
    fn name(range: Range, anchor: &Anchor) -> String {
        range.label(anchor, anchor.context_last)
    }

    /// Lays a range against `second` as `newest` does, on a page that reaches back
    /// `reach_seconds`.
    fn newest_reaching(second: u64, reach_seconds: u64) -> Anchor {
        Anchor {
            selected: second,
            context_last: second,
            reach_seconds,
        }
    }

    #[test]
    fn a_length_is_never_told_shorter_than_it_is_by_much() {
        // Goal: a stretch of nearly a minute and a half never reads as a minute.
        // Method: name lengths on both sides of where the words take another unit.
        assert_eq!(length_words(85), "85 seconds");
        assert_eq!(length_words(100), "1 min 40 s");
        assert_eq!(length_words(3_600), "1 hour");
        assert_eq!(length_words(6_508), "1 h 48 min");
    }

    #[test]
    fn a_range_reaches_back_as_far_as_the_page_reaches() {
        // Goal: a page that reaches back a day, as one drawn from files that keep a day does,
        // shows a day, and a stretch from its oldest second, while a page that reaches back an
        // hour shows its hour.
        // Method: resolve a day and a stretch from the oldest second on a page that reaches back
        // a day, and a day on one that reaches back an hour.
        assert_eq!(
            Range::Last(DAY_SECONDS).window(&newest_reaching(200_000, DAY_SECONDS)),
            TimeWindow {
                first: 113_601,
                span: DAY_SECONDS
            }
        );
        assert_eq!(
            Range::Between {
                first: 113_601,
                last: 120_000
            }
            .window(&newest_reaching(200_000, DAY_SECONDS)),
            TimeWindow {
                first: 113_601,
                span: 6400
            }
        );
        assert_eq!(
            Range::Last(DAY_SECONDS).window(&newest(200_000)),
            TimeWindow {
                first: 196_401,
                span: 3600
            }
        );
    }

    #[test]
    fn a_long_range_around_an_older_hold_stays_within_the_retention_period() {
        // A clock jump leaves the held tick far before the ordinary minute.
        // Ask for a week and check that only a minute around the tick is read.
        let anchor = Anchor {
            selected: 10_000,
            context_last: 17_280_000,
            reach_seconds: 60,
        };

        let window = Range::minutes(10_080).held_window(&anchor);

        assert_eq!(
            window,
            TimeWindow {
                first: 10_000,
                span: 60
            }
        );
    }

    #[test]
    fn a_young_recording_fills_the_default_range() {
        // Goal: a new recording's charts are at least half full from its eighth second on, and the
        // default range is its own from its tenth minute on.
        // Method: ask for the range at each side of the seconds it changes at.
        let filled = |recorded| Range::History.filled(recorded);

        assert_eq!(filled(0), Range::Last(15));
        assert_eq!(filled(15), Range::Last(15));
        assert_eq!(filled(16), Range::Last(30));
        assert_eq!(filled(60), Range::Last(60));
        assert_eq!(filled(61), Range::Last(90));
        assert_eq!(filled(600), Range::Last(600));
        assert_eq!(filled(601), Range::History);
        assert_eq!(filled(u64::MAX), Range::History);
    }

    #[test]
    fn a_range_that_grows_with_its_recording_seldom_changes() {
        // Goal: the charts of a new recording change their scale a few times and not each minute,
        // and never leave more than a third of the plot empty once it holds two minutes.
        // Method: follow the range through a week, second by second, as the recording grows.
        const WEEK_SECONDS: u64 = 7 * DAY_SECONDS;
        let mut lengths = Vec::new();
        for recorded in 1..=WEEK_SECONDS {
            let seconds = grown_seconds(recorded);
            if lengths.last() != Some(&seconds) {
                lengths.push(seconds);
            }
            assert!(seconds >= recorded, "{recorded}");
            assert!(
                recorded < 120 || (seconds - recorded) * 3 <= seconds,
                "{recorded}"
            );
        }

        let minutes = |range: std::ops::Range<usize>| -> Vec<u64> {
            lengths[range].iter().map(|length| length / 60).collect()
        };
        assert_eq!(lengths[..6], [15, 30, 45, 60, 90, 120]);
        assert_eq!(minutes(6..16), [3, 4, 6, 8, 10, 15, 20, 30, 45, 60]);
        assert_eq!(minutes(16..23), [90, 120, 180, 240, 360, 540, 720]);
        assert_eq!(lengths.last(), Some(&WEEK_SECONDS));
        assert_eq!(lengths.len(), 32);
    }

    #[test]
    fn a_range_is_filled_up_to_its_own_length() {
        // Goal: a range that follows the newest second never shows more than its own length, and a
        // stretch of the past keeps its ends.
        // Method: fill a range of 5 minutes from recordings of 10 seconds and of an hour, and a
        // stretch from one of 10 seconds.
        let stretch = Range::Between {
            first: 100,
            last: 109,
        };

        assert_eq!(Range::Last(300).filled(10), Range::Last(15));
        assert_eq!(Range::Last(300).filled(3_600), Range::Last(300));
        assert_eq!(stretch.filled(10), stretch);
    }

    #[test]
    fn a_range_picked_while_held_near_the_oldest_second_keeps_its_length() {
        // Goal: a range picked while a second near the oldest the page reaches is held starts at
        // that oldest second and keeps its length, however far back the page reaches.
        // Method: hold a second a hundred seconds past the oldest of a page that reaches back a
        // day, and pick an hour.
        let anchor = Anchor {
            selected: 113_700,
            context_last: 200_000,
            reach_seconds: DAY_SECONDS,
        };

        let window = Range::Last(3600).held_window(&anchor);

        assert_eq!(
            window,
            TimeWindow {
                first: 113_601,
                span: 3600
            }
        );
    }

    #[test]
    fn the_whole_history_ends_at_the_selected_second() {
        // Goal: the default range shows its 900 seconds.
        // Method: resolve it for a long recording and for one younger than 900 seconds.
        assert_eq!(
            Range::History.window(&newest(2000)),
            TimeWindow {
                first: 1101,
                span: 900
            }
        );
        assert_eq!(
            Range::History.window(&newest(100)),
            TimeWindow {
                first: 0,
                span: 101
            }
        );
    }

    #[test]
    fn a_last_range_follows_the_selected_second() {
        // Goal: "Last 5 minutes" keeps its end on the newest second as the recording grows.
        // Method: resolve it for two selected seconds one apart.
        assert_eq!(
            Range::Last(300).window(&newest(2000)),
            TimeWindow {
                first: 1701,
                span: 300
            }
        );
        assert_eq!(
            Range::Last(300).window(&newest(2001)),
            TimeWindow {
                first: 1702,
                span: 300
            }
        );
    }

    #[test]
    fn a_range_never_reaches_beyond_the_loaded_history() {
        // Goal: a range longer than the loaded hour, or one that slid out of it, shows what is
        // loaded. Method: ask for more than 3600 seconds and for a stretch that ended before it.
        assert_eq!(
            Range::Last(7200).window(&newest(2000)),
            TimeWindow {
                first: 0,
                span: 2001
            }
        );
        assert_eq!(
            Range::Last(7200).window(&newest(5000)),
            TimeWindow {
                first: 1401,
                span: 3600
            }
        );
        assert_eq!(
            Range::Between {
                first: 500,
                last: 600
            }
            .window(&newest(5000)),
            Range::History.window(&newest(5000))
        );
        assert_eq!(
            Range::Between {
                first: 4000,
                last: 4500
            }
            .window(&newest(5000)),
            TimeWindow {
                first: 4000,
                span: 501
            }
        );
    }

    #[test]
    fn a_last_range_longer_than_the_default_history_reaches_back_that_far() {
        // Goal: "Last 30 minutes" shows 1800 seconds, which is beyond the 900 of the default view.
        // Method: resolve 30 and 60 minutes for a long recording and for a short one.
        assert_eq!(
            Range::Last(1800).window(&newest(5000)),
            TimeWindow {
                first: 3201,
                span: 1800
            }
        );
        assert_eq!(
            Range::Last(3600).window(&newest(5000)),
            TimeWindow {
                first: 1401,
                span: 3600
            }
        );
        assert_eq!(
            Range::Last(1800).window(&newest(100)),
            TimeWindow {
                first: 0,
                span: 101
            }
        );
    }

    #[test]
    fn a_selection_can_start_before_the_default_history() {
        // Goal: a drag across a 60-minute view may select seconds older than 15 minutes.
        // Method: resolve a stretch that starts 40 minutes back.
        assert_eq!(
            Range::Between {
                first: 2600,
                last: 2700
            }
            .window(&newest(5000)),
            TimeWindow {
                first: 2600,
                span: 101
            }
        );
    }

    #[test]
    fn a_fixed_range_keeps_its_seconds() {
        // Goal: a selection made on a chart stays where it was drawn while the reader looks.
        // Method: resolve the same stretch against a later selected second.
        let range = Range::Between {
            first: 1800,
            last: 1859,
        };
        let expected = TimeWindow {
            first: 1800,
            span: 60,
        };

        assert_eq!(range.window(&newest(1900)), expected);
        assert_eq!(range.window(&newest(1950)), expected);
    }

    #[test]
    fn the_whole_history_holds_a_selected_second_at_its_middle() {
        // Goal: the default range shows the 900 seconds the page holds around a selected
        // second that has 450 seconds after it.
        // Method: resolve it for second 1000 with seconds held to 1450.
        assert_eq!(
            Range::History.window(&Anchor {
                selected: 1000,
                context_last: 1450,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 551,
                span: 900
            }
        );
    }

    #[test]
    fn a_short_range_keeps_a_selected_second_in_view() {
        // Goal: a range shorter than the seconds held after a selected second still shows that
        // second, at its middle, with the seconds a step past it reaches.
        // Method: resolve the last 60 seconds for second 1000 with seconds held to 1450.
        assert_eq!(
            Range::Last(60).window(&Anchor {
                selected: 1000,
                context_last: 1450,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 971,
                span: 60
            }
        );
    }

    #[test]
    fn a_range_ends_where_the_held_seconds_end() {
        // Goal: a range never reaches past the last second the page holds, so a selected second
        // with fewer seconds after it than half the range sits right of the middle.
        // Method: resolve the last 60 seconds for second 1000 with seconds held to 1010.
        assert_eq!(
            Range::Last(60).window(&Anchor {
                selected: 1000,
                context_last: 1010,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 951,
                span: 60
            }
        );
    }

    #[test]
    fn a_range_picked_while_held_ends_where_the_charts_were_drawn() {
        // Goal: while a second is held, a range that still holds it ends at the last second the
        // charts were drawn to, so the charts keep their place instead of centring the second.
        // Method: hold second 4701, the oldest of the last 5 minutes of charts drawn to 5000, and
        // resolve the last 5 minutes.
        assert_eq!(
            Range::Last(300).held_window(&Anchor {
                selected: 4701,
                context_last: 5000,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 4701,
                span: 300
            }
        );
    }

    #[test]
    fn a_range_picked_while_held_centres_a_second_it_would_leave_out() {
        // Goal: while a second is held, a range too short to hold it where the charts end puts
        // it at its middle. Method: hold second 3000 over charts drawn to 5000 and resolve the
        // last 5 minutes and the default 15.
        assert_eq!(
            Range::Last(300).held_window(&Anchor {
                selected: 3000,
                context_last: 5000,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 2851,
                span: 300
            }
        );
        assert_eq!(
            Range::History.held_window(&Anchor {
                selected: 3000,
                context_last: 5000,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 2551,
                span: 900
            }
        );
    }

    #[test]
    fn a_range_picked_while_held_keeps_its_length_near_the_oldest_loaded_second() {
        // Goal: a range centred on a held second near the oldest second of the loaded hour moves
        // later so it stays whole, rather than losing the seconds before the hour. Method: hold
        // second 1500 over charts drawn to 5000, whose hour starts at 1401, and resolve the last
        // 30 minutes.
        assert_eq!(
            Range::Last(1800).held_window(&Anchor {
                selected: 1500,
                context_last: 5000,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 1401,
                span: 1800
            }
        );
    }

    #[test]
    fn a_dragged_range_keeps_its_seconds_while_held() {
        // Goal: a stretch dragged out on a chart stays where it was drawn while a second outside
        // it is held. Method: hold second 3000 over charts drawn to 5000 and resolve a stretch
        // from 4000 to 4100.
        assert_eq!(
            Range::Between {
                first: 4000,
                last: 4100
            }
            .held_window(&Anchor {
                selected: 3000,
                context_last: 5000,
                reach_seconds: LOADED_SECONDS
            }),
            TimeWindow {
                first: 4000,
                span: 101
            }
        );
    }

    #[test]
    fn a_selection_is_ordered_and_never_shorter_than_the_shortest_range() {
        // Goal: dragging right to left selects the same stretch, and a stray click selects none.
        // Method: build selections from both drag directions and from two nearby seconds.
        let forward = Range::selection(1800, 1860);
        let backward = Range::selection(1860, 1800);

        assert_eq!(forward, backward);
        assert_eq!(
            forward,
            Some(Range::Between {
                first: 1800,
                last: 1860
            })
        );
        assert_eq!(Range::selection(1800, 1802), None);
    }

    #[test]
    fn a_fraction_of_the_window_names_a_second() {
        // Goal: pointing at a zoomed chart names the second under the pointer.
        // Method: read the edges and the middle of a 60-second window, and fractions outside it.
        let window = TimeWindow {
            first: 1800,
            span: 60,
        };

        assert_eq!(window.second_at(0.0), Some(1800));
        assert_eq!(window.second_at(0.5), Some(1830));
        assert_eq!(window.second_at(1.0), Some(1859));
        assert_eq!(window.second_at(-0.1), None);
        assert_eq!(window.second_at(1.1), None);
        assert_eq!(window.second_at(f32::NAN), None);
    }

    #[test]
    fn a_second_names_the_middle_of_its_place_in_the_window() {
        // Goal: the cursor of a second sits mid-way through that second, as a hover does.
        // Method: place seconds inside and outside a 60-second window.
        let window = TimeWindow {
            first: 1800,
            span: 60,
        };

        assert_eq!(window.fraction_of(1800), Some(0.5 / 60.0));
        assert_eq!(window.fraction_of(1859), Some(59.5 / 60.0));
        assert_eq!(window.fraction_of(1799), None);
        assert_eq!(window.fraction_of(1860), None);
    }

    /// The seconds of 30 days, the longest range a chart of the recording shows.
    const MONTH_SECONDS: u64 = 30 * 86_400;

    #[test]
    fn a_fraction_of_a_month_names_a_second() {
        // Goal: pointing at a chart of a month names the second under the pointer, as it does on
        // a chart of an hour. Method: read the middle of a 30-day window, then place a second near
        // its end and read the second back from where it sits.
        let month = TimeWindow {
            first: 1_796_119_200,
            span: MONTH_SECONDS,
        };
        let late = month.first + MONTH_SECONDS - 7;

        let middle = month.second_at(0.5);
        let placed = month
            .fraction_of(late)
            .and_then(|fraction| month.second_at(fraction));

        assert_eq!(middle, Some(month.first + MONTH_SECONDS / 2));
        assert_eq!(placed, Some(late));
    }

    #[test]
    fn zooming_a_month_to_its_last_day_spreads_the_day_across_the_width() {
        // Goal: a chart of a month zoomed to its last day draws that day edge to edge.
        // Method: zoom a panel whose readings stand at 0, 0.5 and 0.998 of a month to its last
        // day, and read where the newest reading lands.
        let mut panel = history_panel();
        panel.window = Some(TimeWindow {
            first: 0,
            span: MONTH_SECONDS,
        });
        let last_day = TimeWindow {
            first: MONTH_SECONDS - 86_400,
            span: 86_400,
        };

        zoom(&mut panel, last_day);

        assert_eq!(panel.window, Some(last_day));
        let positions = panel.positions.unwrap();
        assert!((positions[2] - 0.94).abs() < 1e-4);
    }

    fn history_panel() -> crate::data::Panel {
        // Three readings at 0:00, 7:30 and 14:59 of a 900-second window starting at second 1101.
        let panel = serde_json::json!({
            "selectedIndex": 2, "positions": [0.0, 0.5, 0.998], "segments": [0, 0, 0],
            "id": "p", "title": "P", "unit": "%",
            "lines": [{"name": "a", "color": "#fff", "values": [1.0, 2.0, 3.0]}],
        });
        let mut panel: crate::data::Panel = serde_json::from_value(panel).unwrap();
        panel.window = Some(Range::History.window(&newest(2000)));
        panel
    }

    #[test]
    fn zooming_a_panel_spreads_the_view_across_its_width_and_keeps_every_reading() {
        // Goal: a zoomed chart draws the chosen seconds edge to edge while indices keep naming
        // the same observations, so hover and inspection still find them.
        // Method: zoom to the second half, read the positions, then zoom back out.
        let mut panel = history_panel();
        let second_half = TimeWindow {
            first: 1551,
            span: 450,
        };

        zoom(&mut panel, second_half);

        assert_eq!(panel.window, Some(second_half));
        assert_eq!(panel.lines[0].values.len(), 3);
        assert_eq!(panel.selected_index, Some(2));
        let positions = panel.positions.clone().unwrap();
        assert!((positions[0] + 1.0).abs() < 1e-6);
        assert!(positions[1].abs() < 1e-6);
        assert!((positions[2] - 0.996).abs() < 1e-4);

        zoom(&mut panel, Range::History.window(&newest(2000)));

        let restored = panel.positions.unwrap();
        assert!((restored[1] - 0.5).abs() < 1e-6);
        assert!((restored[2] - 0.998).abs() < 1e-4);
    }

    #[test]
    fn zooming_a_copy_of_a_panel_copies_no_line() {
        // Goal: a page whose range follows the newest second moves every chart each second, without
        // copying the lines, which are most of a chart over a day of many Apps.
        // Method: zoom a copy, and see that both hold the same lines in memory until one changes.
        let panel = history_panel();
        let mut moved = panel.clone();

        zoom(
            &mut moved,
            TimeWindow {
                first: 1551,
                span: 450,
            },
        );

        assert_eq!(moved.lines.as_ptr(), panel.lines.as_ptr());
        moved.lines[0].values[0] = None;
        assert_eq!(panel.lines[0].values[0], Some(1.0));
    }

    #[test]
    fn zooming_leaves_a_panel_without_a_clock_alone() {
        // Goal: a chart that is not drawn against the clock keeps its own axis.
        // Method: zoom a panel with no window and compare its positions.
        let mut panel = history_panel();
        panel.window = None;

        zoom(
            &mut panel,
            TimeWindow {
                first: 1551,
                span: 450,
            },
        );

        assert_eq!(panel.positions, Some(vec![0.0, 0.5, 0.998]));
    }

    #[test]
    fn minutes_are_held_to_the_longest_a_recording_keeps() {
        // Goal: a number of minutes names that many, up to the longest a recording keeps, and
        // the default history is the range of its own length.
        // Method: build ranges of one, fifteen, ninety minutes, a day and more than ten years.
        assert_eq!(Range::minutes(1), Range::Last(60));
        assert_eq!(Range::minutes(15), Range::History);
        assert_eq!(Range::minutes(90), Range::Last(5400));
        assert_eq!(Range::minutes(1440), Range::Last(DAY_SECONDS));
        assert_eq!(
            Range::minutes(u64::MAX),
            Range::Last(RetentionPeriod::SECONDS_MAX)
        );
    }

    #[test]
    fn a_range_longer_than_the_page_reaches_is_named_for_what_it_shows() {
        // Goal: the picker names the seconds the charts show where the page reaches back less
        // than the range.
        // Method: name ninety minutes and a day on a page that reaches back an hour.
        assert_eq!(name(Range::Last(5400), &newest(9000)), "Last hour");
        assert_eq!(name(Range::Last(DAY_SECONDS), &newest(90_000)), "Last hour");
    }

    #[test]
    fn a_range_longer_than_the_page_reaches_is_the_choice_of_what_it_shows() {
        // Goal: the picker ticks the choice of the seconds the charts show, so a range a minute
        // past the hour a page reaches back, as the custom stepper makes at the hour, ticks the
        // hour, as a range past the reach that the default history fills ticks the history.
        // Method: show a range past the reach, one within it and each other kind of range on a
        // page that reaches back an hour, and a range past fifteen minutes on one that reaches
        // back fifteen.
        let shown = [
            Range::Last(3660),
            Range::Last(1800),
            Range::History,
            Range::Between {
                first: 10,
                last: 9000,
            },
        ]
        .map(|range| range.shown(HOUR_SECONDS));

        assert_eq!(
            shown,
            [
                Range::minutes(60),
                Range::Last(1800),
                Range::History,
                Range::Between {
                    first: 10,
                    last: 9000
                },
            ]
        );
        assert_eq!(
            Range::Last(HOUR_SECONDS).shown(HISTORY_SECONDS),
            Range::History
        );
    }

    #[test]
    fn a_selected_week_names_both_dates() {
        // Match both ends of a pinned week to the local dates on the axis.
        let first = 1_700_000_000;
        let last = first + 7 * DAY_SECONDS - 1;
        let week = Range::Between { first, last };
        let label = name(week, &newest_reaching(last, 7 * DAY_SECONDS));

        let dates = crate::chart_axes::tick_labels(&[(0.0, first), (1.0, last)]);
        assert!(label.starts_with(&dates[0].1), "{label}");
        assert!(label.contains(&dates[1].1), "{label}");
    }

    #[test]
    fn a_range_is_named_for_the_reader() {
        // Goal: the picker says what the charts show.
        // Method: name the whole history, whole and part minutes, whole and part hours, days, and
        // a selected stretch.
        assert_eq!(name(Range::History, &newest(2000)), "Last 15 minutes");
        assert_eq!(name(Range::Last(60), &newest(2000)), "Last minute");
        assert_eq!(name(Range::Last(300), &newest(2000)), "Last 5 minutes");
        assert_eq!(name(Range::Last(90), &newest(2000)), "Last 90 seconds");
        assert_eq!(name(Range::Last(1800), &newest(2000)), "Last 30 minutes");
        assert_eq!(name(Range::Last(3600), &newest(5000)), "Last hour");
        let month = newest_reaching(3_000_000, 30 * DAY_SECONDS);
        assert_eq!(name(Range::Last(5400), &month), "Last 90 minutes");
        assert_eq!(name(Range::Last(108), &month), "Last 1 min 48 s");
        assert_eq!(name(Range::Last(6508), &month), "Last 1 h 48 min");
        assert_eq!(name(Range::Last(7200), &month), "Last 2 hours");
        assert_eq!(name(Range::Last(21_600), &month), "Last 6 hours");
        assert_eq!(name(Range::Last(DAY_SECONDS), &month), "Last day");
        assert_eq!(name(Range::Last(7 * DAY_SECONDS), &month), "Last 7 days");
        assert_eq!(name(Range::Last(30 * DAY_SECONDS), &month), "Last 30 days");
        let stretch = Range::Between {
            first: 1800,
            last: 1859,
        };
        assert!(name(stretch, &newest(2000)).contains(" – "));
    }

    #[test]
    fn a_stretch_of_another_day_is_named_with_that_day() {
        // Goal: an hour picked two days ago does not read as one of today.
        // Method: name one hour on the day it lies in, and two days later.
        const NOON: u64 = 1_798_000_000;
        let hour = Range::Between {
            first: NOON,
            last: NOON + HOUR_SECONDS - 1,
        };
        let anchor = newest_reaching(NOON + 2 * DAY_SECONDS, 7 * DAY_SECONDS);
        let day = crate::chart_axes::other_day(NOON, anchor.context_last).unwrap();

        let same_day = hour.label(&anchor, NOON + HOUR_SECONDS);
        let later = hour.label(&anchor, anchor.context_last);

        assert_eq!(later, format!("{day} {same_day}"));
    }
}
