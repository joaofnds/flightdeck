//! The range a reader types, such as `2h`, `14:00 - 15:30` or `yesterday`.

use std::cmp::Reverse;

use recording_files::retention::RetentionPeriod;

use crate::chart_axes::local_parts;
use crate::hour_cycle::HourCycle;
use crate::live_time_navigation::local_second;

const DAY_SECONDS: u64 = 86_400;
const HOUR_SECONDS: i64 = 3_600;
/// The most pairs of a number and a unit one length holds, as in `1d 2h 3m 4s`.
const LENGTH_PARTS_MAX: usize = 4;
/// The days as macOS counts them, from Sunday. The first three letters of each name it too, as they
/// do each month.
const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];
const MONTH_NAMES: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const MIDNIGHT: &str = "00:00:00";
/// Words a reader of either clock would type.
const EXAMPLES: &str = "Try 2h, 9:00 - 10:30, since 8:00 or yesterday.";
const TWO_DAYS: &str = "Name both days, as in 28 dec - 29 dec.";
const TOO_LONG: &str = "No recording is that long.";

/// The words a reader may put before a day or a time, which change nothing.
const WORDS_BEFORE: [&str; 3] = ["at", "from", "on"];

/// What typed words ask the charts to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// This many seconds up to the newest, which the charts go on following.
    Past(u64),
    /// Every second the recording holds.
    Everything,
    /// The seconds from `first` to `last`, both included.
    Between { first: u64, last: u64 },
    /// One second, with as much around it as the charts show now.
    At(u64),
}

/// What `text` asks for while the recording's newest second is `newest`. A time without a day is
/// the latest that has passed, since the recording holds nothing later. So is one that may be of
/// either half of the day, as `1:05` may for a reader whose Mac counts the hours by `cycle`.
pub(crate) fn asked_range(text: &str, newest: u64, cycle: HourCycle) -> Result<Asked, String> {
    let text = text.trim().to_lowercase();
    if let "all" | "everything" | "whole recording" = text.as_str() {
        return Ok(Asked::Everything);
    }
    if let Some(start) = text
        .strip_prefix("since ")
        .or_else(|| text.strip_prefix("from "))
        && split(start).is_none()
    {
        return since(latest_reading(start, newest, cycle)?, newest);
    }
    if let Ok(day) = Moment::of(&text)
        && day.clock.is_none()
    {
        return whole_day(&day, newest);
    }
    let words = text
        .strip_prefix("past ")
        .or_else(|| text.strip_prefix("last "))
        .unwrap_or(&text);
    if let Some(seconds) = length(words) {
        return match seconds {
            1..=RetentionPeriod::SECONDS_MAX => Ok(Asked::Past(seconds)),
            _ => Err(TOO_LONG.into()),
        };
    }
    if let Some(ago) = text.strip_suffix(" ago").and_then(length) {
        let second = newest.checked_sub(ago);
        return second.map(Asked::At).ok_or(TOO_LONG.into());
    }
    match split(text.strip_prefix("from ").unwrap_or(&text)) {
        Some((start, end)) => between(start, end, newest, cycle),
        None => Ok(Asked::At(latest_reading(&text, newest, cycle)?)),
    }
}

/// The latest second at or before `newest` that `text` names.
fn latest_reading(text: &str, newest: u64, cycle: HourCycle) -> Result<u64, String> {
    let moment = Moment::of(text)?;
    let second = latest(&moment, newest);
    let other = moment.other_half().filter(|_| cycle == HourCycle::Twelve);
    match other.map(|other| latest(&other, newest)) {
        Some(Ok(other)) => Ok(second.map_or(other, |second| second.max(other))),
        Some(Err(_)) | None => second,
    }
}

fn since(first: u64, newest: u64) -> Result<Asked, String> {
    if first > newest {
        return Err("That time is still to come.".into());
    }
    Ok(Asked::Past(newest - first + 1))
}

/// The seconds of the latest `day` that began, as many of them as have passed.
fn whole_day(day: &Moment, newest: u64) -> Result<Asked, String> {
    let first = latest(day, newest)?;
    until(first, following(MIDNIGHT, first)?, newest)
}

/// The seconds from `first` to the last before `end`, as many of them as have passed.
fn until(first: u64, end: u64, newest: u64) -> Result<Asked, String> {
    if end > newest {
        return since(first, newest);
    }
    if end <= first {
        return Err("That range ends before it starts.".into());
    }
    Ok(Asked::Between {
        first,
        last: end - 1,
    })
}

fn between(start: &str, end: &str, newest: u64, cycle: HourCycle) -> Result<Asked, String> {
    if end.trim() == "now" {
        return since(latest_reading(start, newest, cycle)?, newest);
    }
    let (start, end) = (Moment::of(start), Moment::of(end));
    // The 12 of `dec 10 - 12` and the 10 of `10 - 12 dec` may be a day or a time.
    if whole(&start) && !dated(&end) || whole(&end) && !dated(&start) {
        return Err(TWO_DAYS.into());
    }
    let (start, end) = (start?, end?);
    // Where one of the two says its half, as in `1:05 - 1:20 pm`, the other may be of either.
    let said = [&start, &end].map(|moment| moment.half == Half::Said);
    let either = cycle == HourCycle::Twelve || said.contains(&true);
    let one_day = start.day.is_none() || end.day.is_none();
    let other = |moment: &Moment| moment.other_half().filter(|_| either && one_day);
    let (starts, ends) = ([other(&start), Some(start)], [other(&end), Some(end)]);

    let starts = starts.iter().flatten();
    let pairs = starts.flat_map(|start| ends.iter().flatten().map(move |end| (start, end)));
    let mut read: Vec<_> = pairs
        .map(|(start, end)| between_moments(start, end, newest))
        .collect();
    let asked = read.iter().flatten();
    match asked.min_by_key(|read| (read.length, Reverse(read.last))) {
        Some(shortest) => Ok(shortest.asked),
        // The last is of the words as they stand.
        None => read.pop().ok_or(EXAMPLES)?.map(|read| read.asked),
    }
}

/// One way to read the two ends of a range.
struct Between {
    asked: Asked,
    length: u64,
    last: u64,
}

/// The seconds from `start` to `end`, as many of them as have passed.
fn between_moments(start: &Moment, end: &Moment, newest: u64) -> Result<Between, String> {
    let clock = end.clock.as_deref().filter(|_| end.day.is_none());
    let (first, end) = if let (Some(_), Some(clock)) = (&start.day, clock) {
        let first = latest(start, newest)?;
        (first, following(clock, first)?)
    } else {
        let last = latest(end, newest)?;
        let end = match end.clock {
            Some(_) => last,
            None => following(MIDNIGHT, last)?,
        };
        (latest(start, start.bound(end, newest))?, end)
    };
    let asked = until(first, end, newest)?;
    let last = (end - 1).min(newest);
    Ok(Between {
        asked,
        length: last - first + 1,
        last,
    })
}

/// Whether words name a day without a time of it.
fn whole(moment: &Result<Moment, String>) -> bool {
    moment.as_ref().is_ok_and(|moment| moment.clock.is_none())
}

/// Whether words name a day.
fn dated(moment: &Result<Moment, String>) -> bool {
    moment.as_ref().is_ok_and(|moment| moment.day.is_some())
}

/// The two ends of a range. The hyphens inside a date part no range.
fn split(text: &str) -> Option<(&str, &str)> {
    [" to ", " - ", "–"]
        .iter()
        .find_map(|between| text.split_once(between))
        .or_else(|| {
            let (start, end) = text.split_once('-')?;
            (!start.is_empty() && !end.contains('-')).then_some((start, end))
        })
}

/// The seconds of a length such as `90 sec`, `1h 30m` or `hour`, none where `text` is no length.
fn length(text: &str) -> Option<u64> {
    let mut rest = text.trim();
    match rest {
        "minute" => return Some(60),
        "hour" => return Some(3_600),
        "day" => return Some(DAY_SECONDS),
        "week" => return Some(7 * DAY_SECONDS),
        _ => {}
    }
    let mut total = 0.0;
    for _ in 0..LENGTH_PARTS_MAX {
        let digits =
            rest.find(|character: char| !character.is_ascii_digit() && character != '.')?;
        let (number, after) = rest.split_at(digits);
        let after = after.trim_start();
        let letters = after
            .find(|character: char| !character.is_ascii_alphabetic())
            .unwrap_or(after.len());
        let (unit, after) = after.split_at(letters);
        total += number.parse::<f64>().ok()? * unit_seconds(unit)?;
        rest = after.trim_start();
        if rest.is_empty() {
            return num_traits::ToPrimitive::to_u64(&total.round()).or(Some(u64::MAX));
        }
    }
    None
}

fn unit_seconds(unit: &str) -> Option<f64> {
    match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60.0),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3_600.0),
        "d" | "day" | "days" => Some(86_400.0),
        "w" | "wk" | "wks" | "week" | "weeks" => Some(604_800.0),
        _ => None,
    }
}

/// A clock time, a day or both, as a reader names them.
struct Moment {
    day: Option<Day>,
    /// The time as `HH:MM:SS`, with the offset from UTC a repeated time needs. None where the
    /// words name a day alone.
    clock: Option<String>,
    half: Half,
}

/// What words say of the half of the day a time is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Half {
    /// They end with `am` or `pm`.
    Said,
    /// It may be either for a reader who counts twelve hours, as `1:05` may.
    Open,
    /// The hour tells it, as in `01:05` and `13:05`, or they name no time.
    Told,
}

#[derive(Clone)]
enum Day {
    Date(String),
    /// The latest day of this month and number, as `MM-DD`.
    OfYear(String),
    /// Days since Sunday.
    Weekday(i32),
    Yesterday,
    Today,
}

impl Moment {
    fn of(text: &str) -> Result<Self, String> {
        let words: Vec<&str> = text
            .split_whitespace()
            .filter(|word| !WORDS_BEFORE.contains(word))
            .collect();
        let (day, words) = match Day::beside(&words) {
            Some((day, [])) => {
                return Ok(Self {
                    day: Some(day),
                    clock: None,
                    half: Half::Told,
                });
            }
            Some((day, rest)) => (Some(day), rest),
            None => (None, words.as_slice()),
        };
        let mut words = words.iter().copied();
        let time = words.next().ok_or(EXAMPLES)?;
        let mut said = None;
        let mut offset = None;
        for word in words {
            match word {
                "am" | "pm" if said.is_none() => said = Some(word),
                _ if offset.is_none() && word.starts_with(['+', '-']) => offset = Some(word),
                _ => return Err(EXAMPLES.into()),
            }
        }
        let clock = clock_text(time, said)?;
        let half = if said.is_some() || time.ends_with('m') {
            Half::Said
        } else if !time.starts_with('0') && hour_of(&clock).is_some_and(|hour| hour <= 12) {
            Half::Open
        } else {
            Half::Told
        };

        Ok(Self {
            day,
            half,
            clock: Some(match offset {
                Some(offset) => format!("{clock} {offset}"),
                None => clock,
            }),
        })
    }

    /// The same time in the other half of the day, where the words leave open which it is of.
    fn other_half(&self) -> Option<Self> {
        let clock = self.clock.as_ref().filter(|_| self.half == Half::Open)?;
        let hour = (hour_of(clock)? + 12) % 24;
        Some(Self {
            day: self.day.clone(),
            clock: Some(format!("{hour:02}{}", clock.get(2..)?)),
            half: Half::Told,
        })
    }

    /// The last second at which a range that ends at `end` may start with this moment. A weekday,
    /// a day of a month or a time is the latest before the end, and any other day is the same
    /// whatever the end.
    fn bound(&self, end: u64, newest: u64) -> u64 {
        match self.day {
            Some(Day::Date(_) | Day::Yesterday | Day::Today) => newest,
            Some(Day::OfYear(_) | Day::Weekday(_)) | None => end.saturating_sub(1).min(newest),
        }
    }
}

impl Day {
    /// The day `words` start or end with and the other words, none where they name no day there.
    fn beside<'words, 'text>(words: &'words [&'text str]) -> Option<(Self, &'words [&'text str])> {
        if let [first, second, rest @ ..] = words
            && let Some(day) = Self::of_month(first, second)
        {
            return Some((day, rest));
        }
        if let [rest @ .., first, second] = words
            && let Some(day) = Self::of_month(first, second)
        {
            return Some((day, rest));
        }
        if let [first, rest @ ..] = words
            && let Some(day) = Self::of(first)
        {
            return Some((day, rest));
        }
        let (last, rest) = words.split_last()?;
        Some((Self::of(last)?, rest))
    }

    /// The day two words name in either order, as in `28 dec` or `december 28`.
    fn of_month(first: &str, second: &str) -> Option<Self> {
        Self::of_year(first, second).or_else(|| Self::of_year(second, first))
    }

    /// The day `number` of `month`, as in `28 dec` or `28 december`.
    fn of_year(number: &str, month: &str) -> Option<Self> {
        let day = number.parse::<u8>().ok()?;
        let index = MONTH_NAMES
            .iter()
            .position(|name| month == *name || Some(month) == name.get(..3))?;
        Some(Self::OfYear(format!("{:02}-{day:02}", index + 1)))
    }

    fn of(word: &str) -> Option<Self> {
        match word {
            "yesterday" => return Some(Self::Yesterday),
            "today" => return Some(Self::Today),
            _ => {}
        }
        if word.len() == 10 && word.matches('-').count() == 2 {
            return Some(Self::Date(word.to_owned()));
        }
        let index = WEEKDAYS
            .iter()
            .position(|name| word == *name || Some(word) == name.get(..3))?;
        i32::try_from(index).ok().map(Self::Weekday)
    }
}

/// The hour `clock` starts with, which counts from midnight.
fn hour_of(clock: &str) -> Option<u8> {
    clock.get(..2)?.parse().ok()
}

/// `time` as `HH:MM:SS`, where `half` is the half of the day a twelve-hour time names.
fn clock_text(time: &str, half: Option<&str>) -> Result<String, String> {
    let (time, half) = match half {
        Some(half) => (time, Some(half)),
        None => ["am", "pm"]
            .into_iter()
            .find_map(|half| Some((time.strip_suffix(half)?, Some(half))))
            .unwrap_or((time, None)),
    };
    let parts = time
        .split(':')
        .map(|part| {
            let digits = matches!(part.len(), 1 | 2);
            digits.then(|| part.parse::<u8>().ok()).flatten()
        })
        .collect::<Option<Vec<_>>>()
        .filter(|parts| parts.len() <= 3)
        .ok_or(EXAMPLES)?;
    let hour = match (parts.first().copied(), half) {
        (Some(hour @ 0..=23), None) => hour,
        (Some(hour @ 1..=12), Some("am")) => hour % 12,
        (Some(hour @ 1..=12), Some("pm")) => hour % 12 + 12,
        _ => return Err("No clock shows that hour.".into()),
    };
    let minute = parts.get(1).copied().unwrap_or(0);
    let second = parts.get(2).copied().unwrap_or(0);
    if minute > 59 || second > 59 {
        return Err("No clock shows that time.".into());
    }

    Ok(format!("{hour:02}:{minute:02}:{second:02}"))
}

/// The latest second at or before `bound` that `moment` names.
fn latest(moment: &Moment, bound: u64) -> Result<u64, String> {
    let clock = moment.clock.as_deref().unwrap_or(MIDNIGHT);
    let on = |days| local_second(&format!("{} {clock}", day_text(bound, days)?));
    let second = match &moment.day {
        Some(Day::Date(date)) => local_second(&format!("{date} {clock}"))?,
        Some(Day::OfYear(date)) => {
            let year = i64::from(local_parts(bound).ok_or(EXAMPLES)?.tm_year) + 1900;
            let of = |year| local_second(&format!("{year:04}-{date} {clock}"));
            let second = of(year)?;
            if second <= bound {
                second
            } else {
                of(year - 1)?
            }
        }
        Some(Day::Today) => on(0)?,
        Some(Day::Yesterday) => on(1)?,
        Some(Day::Weekday(weekday)) => {
            let today = local_parts(bound).ok_or(EXAMPLES)?.tm_wday;
            let days = u64::try_from((today - weekday).rem_euclid(7)).map_err(|_| EXAMPLES)?;
            let second = on(days)?;
            if second <= bound {
                second
            } else {
                on(days + 7)?
            }
        }
        None => {
            let second = on(0)?;
            if second <= bound { second } else { on(1)? }
        }
    };
    if second > bound {
        return Err("That time is still to come.".into());
    }
    Ok(second)
}

/// The first second after `first` at which clocks show `clock`.
fn following(clock: &str, first: u64) -> Result<u64, String> {
    let second = local_second(&format!("{} {clock}", day_text(first, 0)?))?;
    if second > first {
        return Ok(second);
    }
    let next = noon(first)? + DAY_SECONDS;
    local_second(&format!("{} {clock}", day_text(next, 0)?))
}

/// The local date `days_before` days before that of `second`.
fn day_text(second: u64, days_before: u64) -> Result<String, String> {
    let noon = noon(second)?.saturating_sub(days_before * DAY_SECONDS);
    let parts = local_parts(noon).ok_or(EXAMPLES)?;
    Ok(format!(
        "{:04}-{:02}-{:02}",
        i64::from(parts.tm_year) + 1900,
        parts.tm_mon + 1,
        parts.tm_mday
    ))
}

/// About noon of the local day of `second`. A day a clock change makes an hour longer or shorter
/// still counts from here as a day of twenty-four hours.
fn noon(second: u64) -> Result<u64, String> {
    let hour = local_parts(second).ok_or(EXAMPLES)?.tm_hour;
    Ok(second.saturating_add_signed((12 - i64::from(hour)) * HOUR_SECONDS))
}

#[cfg(test)]
#[path = "range_words_tests.rs"]
mod tests;
