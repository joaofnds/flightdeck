use std::ops::Range;

use gpui::{App, Hsla, Pixels, TextRun, Window, font, point, px, rgb};
use num_traits::ToPrimitive;

use crate::hour_cycle::HourCycle;

/// The wall-clock seconds a live chart spans, from `first` for `span` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeWindow {
    pub first: u64,
    pub span: u64,
}

impl TimeWindow {
    /// The wall seconds the window shows.
    #[must_use]
    pub fn seconds(self) -> Range<u64> {
        self.first..self.first + self.span
    }

    /// Whether `second` is one of the window's.
    #[must_use]
    pub fn contains(self, second: u64) -> bool {
        second
            .checked_sub(self.first)
            .is_some_and(|offset| offset < self.span)
    }

    /// The second under `fraction` of the window's width, where the right edge belongs to the
    /// last second.
    #[cfg(any(test, feature = "automation"))]
    #[must_use]
    pub fn second_at(self, fraction: f32) -> Option<u64> {
        if !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        let offset = (f64::from(fraction) * self.span.to_f64()?)
            .floor()
            .to_u64()?;

        self.first
            .checked_add(offset.min(self.span.checked_sub(1)?))
    }

    /// What the wall clock reads at `fraction` of the window's width, in seconds.
    pub(crate) fn time_at(self, fraction: f32) -> f64 {
        let seconds = crate::live_plot::time::seconds_f64;
        seconds(self.first) + f64::from(fraction) * seconds(self.span)
    }

    /// Where `second` sits across the window, at the middle of that second.
    #[must_use]
    pub fn fraction_of(self, second: u64) -> Option<f32> {
        let offset = second.checked_sub(self.first)?;
        if offset >= self.span {
            return None;
        }

        ((offset.to_f64()? + 0.5) / self.span.to_f64()?).to_f32()
    }
}

/// The size of a time label under a chart.
pub(crate) const TIME_LABEL_SIZE: f32 = 11.0;
pub(crate) const TIME_LABEL_COLOR: u32 = crate::live_board::ink::LABEL;
/// The room right of a plot. A label that needs more is left out rather than cut in half by the
/// edge of its module.
const TIME_LABEL_ROOM: f32 = crate::live_board::MODULE_PADDING - 4.0;
/// A time label character's width as a share of its size, since a time is mostly digits and colons.
const TIME_GLYPH_WIDTH: f32 = 0.52;
/// Where a time label's line starts below the plot.
pub(crate) const TIME_LABEL_TOP: f32 = 8.5;
pub(crate) const LABEL_LINE: f32 = 15.0;
/// The room time labels take, the space between them included.
struct LabelRoom {
    minutes: f32,
    /// What one without seconds takes in a plot too narrow for two at `minutes`.
    minutes_close: f32,
    seconds: f32,
    /// What one with seconds takes in a plot too narrow for two at `seconds`.
    seconds_close: f32,
}

impl LabelRoom {
    const fn of(cycle: HourCycle) -> Self {
        match cycle {
            HourCycle::TwentyFour => Self {
                minutes: 60.0,
                minutes_close: 40.0,
                seconds: 78.0,
                seconds_close: 65.0,
            },
            HourCycle::Twelve => Self {
                minutes: 74.0,
                minutes_close: 58.0,
                seconds: 96.0,
                seconds_close: 80.0,
            },
        }
    }
}

/// The labels under any plot with room for them, since one alone gives no scale.
const LABELS_MIN: u64 = 2;
const LABELS_MAX: f32 = 16.0;
const DAY: u64 = 86_400;
const TIME_INTERVALS: [u64; 26] = [
    1,
    2,
    5,
    10,
    15,
    20,
    30,
    60,
    120,
    300,
    600,
    900,
    1800,
    3600,
    7200,
    3 * 3600,
    6 * 3600,
    12 * 3600,
    DAY,
    2 * DAY,
    3 * DAY,
    7 * DAY,
    14 * DAY,
    30 * DAY,
    45 * DAY,
    90 * DAY,
];

pub(crate) fn time_label_width(label: &str) -> f32 {
    let characters = u16::try_from(label.chars().count()).map_or(f32::MAX, f32::from);
    characters * TIME_LABEL_SIZE * TIME_GLYPH_WIDTH
}

/// Paints `labels`, each at its share of a plot `width` wide, but for those its end would cut.
pub(crate) fn paint_time_labels(
    labels: Vec<(f32, String)>,
    origin: gpui::Point<Pixels>,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let ends = f32::from(width) + TIME_LABEL_ROOM;
    for (share, label) in labels {
        if f32::from(width) * share + time_label_width(&label) / 2.0 > ends {
            continue;
        }
        let x = origin.x + width * share;
        paint_label(&label, (point(x, origin.y), width), (window, cx));
    }
}

fn paint_label(
    label: &str,
    (center, plot_width): (gpui::Point<Pixels>, Pixels),
    (window, cx): (&mut Window, &mut App),
) {
    let color: Hsla = rgb(TIME_LABEL_COLOR).into();
    let line = window.text_system().shape_line(
        label.to_owned().into(),
        px(TIME_LABEL_SIZE),
        &[TextRun {
            len: label.len(),
            font: font(".SystemUIFont"),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let half = line.width / 2.0;
    let left = (center.x - half).min(center.x + plot_width - line.width);
    let left = left.max(center.x - line.width);
    if let Err(error) = line.paint(
        point(left, center.y + px(TIME_LABEL_TOP)),
        px(LABEL_LINE),
        gpui::TextAlign::Left,
        None,
        window,
        cx,
    ) {
        eprintln!("chart time label: {error}");
    }
}

/// The clock label of each tick, with seconds when any tick falls between two minutes.
#[must_use]
pub fn tick_labels(ticks: &[(f32, u64)]) -> Vec<(f32, String)> {
    let interval = ticks.get(1).map_or(60, |tick| tick.1 - ticks[0].1);
    let labels = ticks.iter();
    labels
        .map(|&(fraction, second)| (fraction, tick_label(second, interval)))
        .collect()
}

/// The time of day at each tick, midnight's as well, for ticks over several days at once.
pub(crate) fn tick_times(ticks: &[(f32, u64)]) -> Vec<(f32, String)> {
    let ticks = ticks.iter();
    ticks
        .map(|&(share, second)| (share, clock(second, false)))
        .collect()
}

/// The clock label of the tick at `second` among ticks `interval` seconds apart, with seconds where
/// some fall between two minutes. It is a day where they are days apart, and at midnight however
/// close they are, since a wide graph has closer ticks than a narrow one beside it and the two name
/// one second alike.
pub(crate) fn tick_label(second: u64, interval: u64) -> String {
    let Some(parts) = local_parts(second) else {
        return "Unavailable".into();
    };
    let midnight = (parts.tm_hour, parts.tm_min, parts.tm_sec) == (0, 0, 0);
    if interval >= DAY || midnight {
        return day_month(&parts);
    }
    clock_text(&parts, !interval.is_multiple_of(60), HourCycle::current())
}

/// Picks the tick interval that gives each label the room its length takes, aligned to local time,
/// and returns each tick's fraction of the window with its second.
#[must_use]
pub fn time_ticks(time: TimeWindow, width: f32) -> Vec<(f32, u64)> {
    if time.span == 0 {
        return Vec::new();
    }
    let ticks = ticks_within(&time.seconds(), tick_seconds(time.span, width)).into_iter();
    ticks
        .map(|second| {
            let elapsed = number_u64(second - time.first);
            (elapsed / number_u64(time.span), second)
        })
        .collect()
}

/// The seconds between two ticks of a chart `width` wide over `span` seconds, which leave each
/// label its room.
pub(crate) fn tick_seconds(span: u64, width: f32) -> u64 {
    tick_seconds_in(span, width, HourCycle::current())
}

fn tick_seconds_in(span: u64, width: f32, cycle: HourCycle) -> u64 {
    let room = LabelRoom::of(cycle);
    let every = |label: f32| time_interval(span, width, label);
    // A window of just as many intervals may begin and end on a tick, whose labels its ends leave
    // out.
    let scaled = |interval: u64| span > LABELS_MIN * interval;
    let interval = every(room.minutes);
    if interval.is_multiple_of(60) {
        // Labels without seconds are short enough to stand closer.
        let close = every(room.minutes_close);
        let keeps = scaled(interval) || !close.is_multiple_of(60);
        return if keeps { interval } else { close };
    }
    let apart = every(room.seconds);
    if scaled(apart) {
        return apart;
    }
    let close = every(room.seconds_close);
    if span / close >= LABELS_MIN {
        close
    } else {
        interval
    }
}

/// The most ticks a chart takes.
const TICKS_MAX: usize = 32;

/// The seconds from the first of `seconds` to their end that fall on every `interval` of local
/// time.
pub(crate) fn ticks_within(seconds: &Range<u64>, interval: u64) -> Vec<u64> {
    assert!(interval > 0);
    let Some(offset) = local_parts(seconds.start).map(|parts| parts.tm_gmtoff) else {
        return Vec::new();
    };
    let local = seconds.start.saturating_add_signed(offset);
    let end = local + (seconds.end - seconds.start);
    let mut ticks = Vec::with_capacity(TICKS_MAX);
    let mut second = local.div_ceil(interval) * interval;
    while second <= end && ticks.len() < TICKS_MAX {
        ticks.push(second.saturating_add_signed(-offset));
        second += interval;
    }
    ticks
}

/// The shortest interval whose ticks stand `label` or more apart on a plot `width` wide over
/// `span` seconds.
fn time_interval(span: u64, width: f32, label: f32) -> u64 {
    let label = label.max(width / LABELS_MAX);
    let mut long = TIME_INTERVALS.into_iter();
    long.find(|interval| number_u64(*interval) * width >= number_u64(span) * label)
        .unwrap_or(span)
}

/// A ninety-day window fits in the exact integer range of a single precision float.
fn number_u64(value: u64) -> f32 {
    let Some(number) = value.to_f32() else {
        unreachable!("every second count fits in a float")
    };
    number
}

/// Local wall-clock time of `second`, as `13:05` or `1:05 PM`, or to the second.
#[must_use]
pub fn clock(second: u64, seconds: bool) -> String {
    clock_in(second, seconds, HourCycle::current())
}

fn clock_in(second: u64, seconds: bool, cycle: HourCycle) -> String {
    let Some(parts) = local_parts(second) else {
        return "Unavailable".into();
    };
    clock_text(&parts, seconds, cycle)
}

/// The same with its day before it where that is not `today`'s, as in `28 Dec 13:05`.
pub(crate) fn clock_dated(second: u64, today: u64, seconds: bool) -> String {
    let time = clock(second, seconds);
    other_day(second, today).map_or_else(|| time.clone(), |day| format!("{day} {time}"))
}

fn clock_text(parts: &libc::tm, seconds: bool, cycle: HourCycle) -> String {
    let minutes = if seconds {
        format!("{:02}:{:02}", parts.tm_min, parts.tm_sec)
    } else {
        format!("{:02}", parts.tm_min)
    };
    match cycle {
        HourCycle::TwentyFour => format!("{:02}:{minutes}", parts.tm_hour),
        HourCycle::Twelve => {
            let hour = (parts.tm_hour + 11) % 12 + 1;
            format!("{hour}:{minutes}{}", half(parts.tm_hour))
        }
    }
}

/// What follows a time of twelve hours, `hour` of which have passed since midnight, with the narrow
/// space macOS writes before it, at which no line breaks.
const fn half(hour: i32) -> &'static str {
    if hour < 12 {
        "\u{202f}AM"
    } else {
        "\u{202f}PM"
    }
}

/// The longest stretch whose ends are named to the second.
pub(crate) const TO_SECOND_MAX: u64 = 600;

/// Whether the ends of the wall seconds `seconds` are named to the second, as those of a short
/// stretch are where it does not start and end with a minute.
pub(crate) fn ends_to_second(seconds: &Range<u64>) -> bool {
    let minutes = seconds.start.is_multiple_of(60) && seconds.end.is_multiple_of(60);
    !minutes && seconds.end - seconds.start <= TO_SECOND_MAX
}

/// The longest stretch whose ends name their offset from UTC where the clock changed between them.
/// A longer one names its days, and its times are not taken for each other.
const OFFSETS_MAX: u64 = DAY;

/// The times the wall seconds `seconds` start and end at, to the second where `to_second`. The end
/// is when the last of them ends, so the two lie as far apart as the interval is long, and typing
/// them asks for the same seconds. A day is named where it is not `today`'s, and both where the
/// interval crosses midnight. The half of a day both times are of is said once, after the second.
fn interval_ends(
    seconds: &Range<u64>,
    today: u64,
    to_second: bool,
    cycle: HourCycle,
) -> [String; 2] {
    let Range { start, end } = *seconds;
    let end_day = other_day(end, start);
    let start_day = other_day(start, if end_day.is_some() { end } else { today });
    let offset = |second| local_parts(second).map(|parts| parts.tm_gmtoff);
    let changed = end - start <= OFFSETS_MAX && offset(start) != offset(end);
    let half_of = |second| local_parts(second).map(|parts| half(parts.tm_hour));
    let one_half = end_day.is_none() && !changed && half_of(start) == half_of(end);

    let mut ends = [(start, start_day), (end, end_day)].map(|(second, day)| {
        let time = clock_in(second, to_second, cycle);
        let time = day.map_or_else(|| time.clone(), |day| format!("{day} {time}"));
        match offset(second).filter(|_| changed) {
            Some(offset) => format!("{time} {}", utc_offset(offset)),
            None => time,
        }
    });
    if let Some(half) = half_of(start).filter(|_| one_half) {
        // A time of twenty-four hours never ends with it.
        ends[0].truncate(ends[0].trim_end_matches(half).len());
    }
    ends
}

/// The times the wall seconds `seconds` start and end at in a sentence, whose reader knows the day.
pub(crate) fn interval_text(seconds: &Range<u64>) -> String {
    let to_second = ends_to_second(seconds);
    interval_ends(seconds, seconds.start, to_second, HourCycle::current()).join(" to ")
}

/// The same for a reader who takes every time for one of `today` unless told.
pub(crate) fn interval_dated(seconds: &Range<u64>, today: u64) -> String {
    let interval = interval_text(seconds);
    // Across midnight the interval names both days itself.
    let one_day = other_day(seconds.start, seconds.end).is_none();
    match other_day(seconds.start, today).filter(|_| one_day) {
        Some(day) => format!("{interval} on {day}"),
        None => interval,
    }
}

/// The name of the wall seconds `seconds` where a range or a menu says them.
pub(crate) fn span_text(seconds: &Range<u64>, today: u64) -> String {
    span_text_in(seconds, today, HourCycle::current())
}

pub(crate) fn span_text_in(seconds: &Range<u64>, today: u64, cycle: HourCycle) -> String {
    interval_ends(seconds, today, ends_to_second(seconds), cycle).join(" – ")
}

/// The wall second the local day of `second` began at.
pub(crate) fn day_start(second: u64) -> u64 {
    let start_by = |parts: &libc::tm| {
        let clock = i64::from(parts.tm_hour) * 3_600
            + i64::from(parts.tm_min) * 60
            + i64::from(parts.tm_sec);
        second.saturating_add_signed(-clock)
    };
    let Some(now) = local_parts(second) else {
        return second / DAY * DAY;
    };
    let start = start_by(&now);
    // The clock may have changed since the day began.
    let then = local_parts(start).unwrap_or(now);
    start.saturating_add_signed(now.tm_gmtoff - then.tm_gmtoff)
}

/// The day of the week and of the month of `second`, as in `Mon 21`.
pub(crate) fn day_name(second: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let parts = local_parts(second);
    let named = parts.and_then(|parts| {
        let day = DAYS.get(usize::try_from(parts.tm_wday).ok()?)?;
        Some(format!("{day} {}", parts.tm_mday))
    });
    named.unwrap_or_else(|| "Unavailable".into())
}

/// The day of `second`, as in `21 Dec`, none where it is that of `last`.
pub(crate) fn other_day(second: u64, last: u64) -> Option<String> {
    let (of, end) = (local_parts(second)?, local_parts(last)?);
    ((of.tm_year, of.tm_yday) != (end.tm_year, end.tm_yday)).then(|| day_month(&of))
}

/// The times a stretch starts and ends at, whose end is none where it follows the Mac.
pub(crate) fn stretch_text(first: u64, end: Option<u64>, today: u64, seconds: bool) -> String {
    let Some(end) = end else {
        return format!("{} – now", clock_dated(first, today, seconds));
    };
    interval_ends(&(first..end), today, seconds, HourCycle::current()).join(" – ")
}

/// About when something began that still goes on at `now`, as a person says it: the hour where that
/// is today, and else the day and the part of it.
pub(crate) fn since_text(second: u64, now: u64) -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let today = day_start(now);
    let Some(parts) = local_parts(second) else {
        return "Unavailable".into();
    };
    if second >= today {
        let into = u64::from(parts.tm_min.unsigned_abs()) * 60 + second % 60;
        let hour = second - into;
        let nearest = if into < 1_800 { hour } else { hour + 3_600 };
        return format!("about {}", clock(nearest, false));
    }
    let day = day_start(second);
    let yesterday = day_start(today.saturating_sub(1));
    // A day of a week ago has the name of today, and none before it is of this week.
    let within_week = second >= day_start(today.saturating_sub(6 * DAY - DAY / 2));
    let named = usize::try_from(parts.tm_wday).ok();
    let named = named.and_then(|index| DAYS.get(index)).copied();
    let name = match named {
        _ if day == yesterday => "yesterday",
        Some(name) if within_week => name,
        _ => return day_month(&parts),
    };
    match parts.tm_hour {
        0..5 => format!("early {name}"),
        5..12 => format!("{name} morning"),
        12..18 => format!("{name} afternoon"),
        _ => format!("{name} evening"),
    }
}

fn day_month(parts: &libc::tm) -> String {
    let Ok(index) = usize::try_from(parts.tm_mon) else {
        return "Unavailable".into();
    };
    let Some(month) = MONTHS.get(index) else {
        return "Unavailable".into();
    };
    format!("{} {month}", parts.tm_mday)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The local date and zone abbreviation of `second`, as in `15 Oct 2026 CEST`.
#[must_use]
pub fn date_with_zone(second: u64) -> String {
    let Some(parts) = local_parts(second) else {
        return "Unavailable".into();
    };
    let Some(date) = date(&parts) else {
        return "Unavailable".into();
    };

    format!("{date} {}", zone(&parts))
}

fn date(parts: &libc::tm) -> Option<String> {
    let index = usize::try_from(parts.tm_mon).ok()?;
    let month = MONTHS.get(index)?;

    Some(format!(
        "{} {month} {}",
        parts.tm_mday,
        i64::from(parts.tm_year) + 1900
    ))
}

pub(crate) fn utc_offset(shift: i64) -> String {
    let minutes = shift.unsigned_abs() / 60;
    let sign = if shift < 0 { '-' } else { '+' };
    format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
}

fn zone(parts: &libc::tm) -> String {
    if parts.tm_zone.is_null() {
        return String::new();
    }
    // localtime_r points tm_zone at a NUL-terminated abbreviation that outlives this call.
    let name = unsafe { std::ffi::CStr::from_ptr(parts.tm_zone) };

    name.to_string_lossy().into_owned()
}

pub(crate) fn local_parts(second: u64) -> Option<libc::tm> {
    let Ok(timestamp) = libc::time_t::try_from(second) else {
        return None;
    };
    let mut output = std::mem::MaybeUninit::<libc::tm>::uninit();
    // Both pointers are valid for the call; only a successful conversion initializes output.
    let result = unsafe { libc::localtime_r(&raw const timestamp, output.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    // localtime_r returned the supplied initialized output pointer.
    Some(unsafe { output.assume_init() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_begins_at_midnight_by_the_local_clock() {
        // Goal: each row of a week holds one day of the user's. Method: every hour of a year, over
        // which the clock may be put forward and back.
        const FIRST: u64 = 1_796_126_400;
        for hour in 0..365 * 24 {
            let second = FIRST + hour * 3_600 + 1_234;

            let start = day_start(second);

            let began = local_parts(start).unwrap();
            let now = local_parts(second).unwrap();
            assert_eq!((began.tm_hour, began.tm_min, began.tm_sec), (0, 0, 0));
            assert_eq!(began.tm_yday, now.tm_yday);
            assert!(start <= second);
        }
    }

    #[test]
    fn a_stretch_names_the_days_its_times_alone_would_hide() {
        // Goal: a day's stretch never reads as one minute, and yesterday's never as today's.
        // Method: read stretches from one local noon in December, on that day and on later ones.
        const HOUR: u64 = 3600;
        const DAY: u64 = 24 * HOUR;
        let near = local_parts(1_798_000_000).expect("the second has a local time");
        let since_midnight = near.tm_hour * 3600 + near.tm_min * 60 + near.tm_sec;
        let noon = 1_798_000_000 - u64::from(since_midnight.unsigned_abs()) + 12 * HOUR;
        let day = day_month(&near);
        let next = other_day(noon + DAY, noon).expect("a day later is another day");

        let text = |last, today| stretch_text(noon, last, today, false);

        assert_eq!(text(Some(noon + HOUR), noon), "12:00 – 13:00");
        assert_eq!(
            text(Some(noon + HOUR), noon + DAY),
            format!("{day} 12:00 – 13:00")
        );
        assert_eq!(
            text(Some(noon + DAY), noon + DAY),
            format!("{day} 12:00 – {next} 12:00")
        );
        assert_eq!(text(None, noon + HOUR), "12:00 – now");
        assert_eq!(text(None, noon + DAY), format!("{day} 12:00 – now"));
    }

    /// The local second `hours` and `minutes` into a day in December without a clock change.
    fn december(hours: u64, minutes: u64) -> u64 {
        day_start(1_798_000_000) + hours * 3_600 + minutes * 60
    }

    #[test]
    fn twelve_hours_are_written_as_the_mac_writes_them() {
        // Goal: a reader whose Mac shows 1:05 PM reads that here too. Method: write a time of each
        // half of the day, both twelves and one to the second.
        let text = |hours, minutes, seconds| {
            clock_in(december(hours, minutes), seconds, HourCycle::Twelve)
        };

        assert_eq!(text(13, 5, false), "1:05\u{202f}PM");
        assert_eq!(text(9, 30, false), "9:30\u{202f}AM");
        assert_eq!(text(0, 7, false), "12:07\u{202f}AM");
        assert_eq!(text(12, 0, false), "12:00\u{202f}PM");
        assert_eq!(text(23, 59, true), "11:59:00\u{202f}PM");
    }

    #[test]
    fn a_stretch_within_one_half_of_a_day_says_it_once() {
        // Goal: a stretch reads as a person writes it, and never leaves a time of the other half
        // unsaid. Method: name the ends of a stretch of an afternoon, of one over noon and of one
        // over midnight, and those of the afternoon in twenty-four hours.
        let ends = |first, end, cycle| {
            interval_ends(&(first..end), december(0, 0), false, cycle).join(" – ")
        };
        let twelve = |first, end| ends(first, end, HourCycle::Twelve);
        let next = other_day(december(24, 0), december(0, 0)).expect("it is the day after");
        let day = other_day(december(0, 0), december(24, 0)).expect("it is the day before");

        assert_eq!(
            twelve(december(13, 5), december(13, 20)),
            "1:05 – 1:20\u{202f}PM"
        );
        assert_eq!(
            twelve(december(11, 50), december(12, 5)),
            "11:50\u{202f}AM – 12:05\u{202f}PM"
        );
        assert_eq!(
            twelve(december(13, 0), december(25, 0)),
            format!("{day} 1:00\u{202f}PM – {next} 1:00\u{202f}AM")
        );
        assert_eq!(
            ends(december(13, 5), december(13, 20), HourCycle::TwentyFour),
            "13:05 – 13:20"
        );
    }

    /// Checks what `since_text` says of `hours` and `minutes` on the local day `days` days before
    /// Tuesday 1 December, on which it is noon.
    fn since(days: u64, (hours, minutes): (u64, u64), said: &str) {
        let today = day_start(1_796_126_400);
        let day = day_start(today - days * DAY + 1);

        let text = since_text(day + hours * 3_600 + minutes * 60, today + 12 * 3_600);

        assert_eq!(text, said);
    }

    #[test]
    fn what_began_today_is_told_by_its_time() {
        // Goal: a person reads when it began as they would say it. Method: two times of this
        // morning, each side of a half hour.
        since(0, (9, 5), "about 09:00");
        since(0, (9, 40), "about 10:00");
    }

    #[test]
    fn what_began_yesterday_is_told_by_the_part_of_the_day() {
        // Goal: as above. Method: each part of yesterday.
        since(1, (3, 0), "early yesterday");
        since(1, (8, 0), "yesterday morning");
        since(1, (15, 0), "yesterday afternoon");
        since(1, (20, 0), "yesterday evening");
    }

    #[test]
    fn what_began_this_week_is_told_by_its_day() {
        // Goal: as above. Method: the evening two days ago and the night six days ago.
        since(2, (20, 0), "Sunday evening");
        since(6, (3, 0), "early Wednesday");
    }

    #[test]
    fn what_began_a_week_ago_is_not_told_as_today() {
        // Goal: no weekday reads as another week's. Method: the same weekday a week before.
        since(7, (20, 0), "24 Nov");
    }

    #[test]
    fn long_windows_space_ticks_across_the_whole_axis() {
        // Check the position against the elapsed time, including dates past the first day.
        for days in [1, 7, 30, 90] {
            let time = TimeWindow {
                first: 1_792_410_000,
                span: days * 86_400,
            };
            let ticks = time_ticks(time, 900.0);
            assert!(ticks.last().unwrap().0 > 0.8);
            for (position, second) in &ticks {
                let expected =
                    (second - time.first).to_f32().unwrap() / time.span.to_f32().unwrap();
                assert!((*position - expected).abs() < f32::EPSILON);
            }
        }
    }

    #[test]
    fn time_ticks_land_on_local_minutes_inside_the_window() {
        // Goal: time labels sit on whole local minutes chosen by the prototype's intervals.
        // Method: tick a 15-minute window at two widths and check spacing and bounds.
        let time = TimeWindow {
            first: 1_792_410_000,
            span: 900,
        };

        let narrow = time_ticks(time, 300.0);
        let wide = time_ticks(time, 1200.0);

        assert!(narrow.len() >= 3);
        assert!(wide.len() > narrow.len());
        for (fraction, second) in narrow.iter().chain(&wide) {
            assert!((0.0..=1.0).contains(fraction));
            assert_eq!(second % 60, 0);
        }
        assert_eq!(narrow[1].1 - narrow[0].1, 300);
    }

    #[test]
    fn a_narrow_plot_still_gets_enough_labels_to_give_its_scale() {
        // Goal: a small graph shows how much time lies across it, not one lone label.
        // Method: tick plots with room for two labels at the usual spacing over fifteen minutes,
        // the narrower as wide as that of the cores in a small window, and over one minute, whose
        // labels carry seconds and are too long to stand closer, as wide as a quarter of the
        // window and narrower.
        let time = |span| TimeWindow {
            first: 1_792_410_000,
            span,
        };
        let interval = |span, width| {
            let ticks = time_ticks(time(span), width);
            ticks[1].1 - ticks[0].1
        };

        assert_eq!(interval(900, 150.0), 300);
        assert_eq!(interval(900, 120.0), 300);
        assert_eq!(interval(60, 250.0), 20);
        assert_eq!(interval(60, 150.0), 30);
    }

    #[test]
    fn an_even_stretch_keeps_two_labels_between_its_ends() {
        // Goal: an hour the user picked from one hour to the next has more under a small graph than
        // its half, since the labels at its ends are left out. Method: tick an hour, a day and a
        // minute under a graph a quarter of the window wide.
        assert_eq!(tick_seconds(3_600, 207.0), 900);
        assert_eq!(tick_seconds(DAY, 207.0), 6 * 3_600);
        assert_eq!(tick_seconds(60, 207.0), 20);
    }

    #[test]
    fn a_stretch_a_few_seconds_over_an_even_one_keeps_its_labels() {
        // Goal: a stretch the user drags is seldom an even one, and a few seconds more never cost
        // a graph two labels of three. Method: tick six minutes and six minutes and three seconds
        // under a small graph.
        assert_eq!(tick_seconds(360, 233.0), 120);
        assert_eq!(tick_seconds(363, 233.0), 120);
    }

    #[test]
    fn time_ticks_of_a_short_window_land_on_whole_seconds() {
        // Goal: a zoomed-in chart still gets a label about every 100 pixels, none of which runs
        // into the next.
        // Method: tick a one-minute window 600 pixels wide and check the spacing and bounds, and
        // then every width a plot has, whose labels are to stand clear of each other.
        let time = TimeWindow {
            first: 1_792_410_000,
            span: 60,
        };

        let ticks = time_ticks(time, 600.0);

        assert!(ticks.len() >= 6);
        for (fraction, second) in &ticks {
            assert!((0.0..=1.0).contains(fraction));
            assert!((time.first..=time.first + time.span).contains(second));
        }
        assert_eq!(ticks[1].1 - ticks[0].1, 10);

        let label = 8.0 * TIME_LABEL_SIZE * TIME_GLYPH_WIDTH;
        for width in (150_u16..1_200).map(f32::from) {
            let ticks = time_ticks(time, width);
            assert!((ticks[1].0 - ticks[0].0) * width >= label * 1.4, "{width}");
        }
    }

    #[test]
    fn labels_of_twelve_hours_stand_clear_of_each_other() {
        // Goal: a longer time never runs into the next. Method: space a minute's, a quarter hour's
        // and a day's ticks under every width a plot has, and compare the widest label each has
        // with the room it gets. 12:08:38 AM is 65.4 points wide at this size and 12:08 AM 48.1,
        // as AppKit measured them on macOS 27.3.
        for (span, label) in [(60, 65.4), (900, 48.1), (DAY, 48.1)] {
            for width in (150_u16..1_200).map(f32::from) {
                let interval = tick_seconds_in(span, width, HourCycle::Twelve);
                let apart = number_u64(interval) / number_u64(span) * width;

                assert!(apart >= label + 8.0, "{label} in {apart} of {width}");
            }
        }
    }

    #[test]
    fn a_tick_at_midnight_names_its_day_however_close_the_ticks_are() {
        // Goal: an axis over several days says where each begins, which its hours repeat, and a
        // wide graph names midnight as the narrow one beside it does, whose ticks are further
        // apart. Method: label four days, a day, an hour and a minute, each across the same local
        // midnight.
        let midnight = day_start(1_767_100_000);
        let day = [tick_label(midnight, DAY)];
        let label_at_midnight = |first: u64, span: u64| {
            let ticks = time_ticks(TimeWindow { first, span }, 900.0);
            let labels = tick_labels(&ticks).into_iter().zip(ticks);
            let at = labels.filter(|(_, (_, second))| *second == midnight);
            at.map(|((_, label), _)| label).collect::<Vec<_>>()
        };

        assert_eq!(label_at_midnight(midnight - DAY, 4 * DAY), day);
        assert_eq!(label_at_midnight(midnight - DAY / 2, DAY), day);
        assert_eq!(label_at_midnight(midnight - 1_800, 3_600), day);
        assert_eq!(label_at_midnight(midnight - 30, 60), day);
    }

    #[test]
    fn tick_labels_show_seconds_only_when_ticks_fall_between_minutes() {
        // Goal: labels stay HH:MM across minutes and gain seconds when ticks are closer.
        // Method: label the ticks of a 15-minute window and of a one-minute window.
        let long = TimeWindow {
            first: 1_792_410_000,
            span: 900,
        };
        let short = TimeWindow {
            first: 1_792_410_000,
            span: 60,
        };

        let minutes = tick_labels(&time_ticks(long, 600.0));
        let seconds = tick_labels(&time_ticks(short, 600.0));

        assert!(minutes.iter().all(|(_, label)| label.len() == 5));
        assert!(seconds.iter().all(|(_, label)| label.len() == 8));
    }
}
