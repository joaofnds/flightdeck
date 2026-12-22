//! The range a reader types, such as `2h`, `14:00 - 15:30` or `yesterday`.

use recording_files::retention::RetentionPeriod;

use crate::chart_axes::local_parts;
use crate::live_time_navigation::local_second;

const DAY_SECONDS: u64 = 86_400;
const HOUR_SECONDS: i64 = 3_600;
/// The most pairs of a number and a unit one length holds, as in `1d 2h 3m 4s`.
const LENGTH_PARTS_MAX: usize = 4;
/// The days as macOS counts them, from Sunday. The first three letters of each name it too.
const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];
const EXAMPLES: &str = "Try 2h, 14:00 - 15:30, since 8:00 or yesterday.";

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
/// the latest that has passed, since the recording holds nothing later.
pub(crate) fn asked_range(text: &str, newest: u64) -> Result<Asked, String> {
    let text = text.trim().to_lowercase();
    match text.as_str() {
        "all" | "everything" | "whole recording" => return Ok(Asked::Everything),
        "today" => return since(day_start(newest, 0)?, newest),
        "yesterday" => {
            return Ok(Asked::Between {
                first: day_start(newest, 1)?,
                last: day_start(newest, 0)? - 1,
            });
        }
        _ => {}
    }
    let words = text
        .strip_prefix("past ")
        .or_else(|| text.strip_prefix("last "))
        .unwrap_or(&text);
    if let Some(seconds) = length(words) {
        return match seconds {
            1..=RetentionPeriod::SECONDS_MAX => Ok(Asked::Past(seconds)),
            _ => Err("No recording is that long.".into()),
        };
    }
    if let Some(start) = text
        .strip_prefix("since ")
        .or_else(|| text.strip_prefix("from "))
        && split(start).is_none()
    {
        return since(latest(&Moment::of(start)?, newest)?, newest);
    }
    match split(text.strip_prefix("from ").unwrap_or(&text)) {
        Some((start, end)) => between(start, end, newest),
        None => Ok(Asked::At(latest(&Moment::of(&text)?, newest)?)),
    }
}

fn since(first: u64, newest: u64) -> Result<Asked, String> {
    if first > newest {
        return Err("That time is still to come.".into());
    }
    Ok(Asked::Past(newest - first + 1))
}

fn between(start: &str, end: &str, newest: u64) -> Result<Asked, String> {
    let start = Moment::of(start)?;
    if end.trim() == "now" {
        return since(latest(&start, newest)?, newest);
    }
    let end = Moment::of(end)?;
    let (first, end) = if start.day.is_some() && end.day.is_none() {
        let first = latest(&start, newest)?;
        (first, following(&end, first)?)
    } else {
        let end = latest(&end, newest)?;
        // The start is a time of its own day, or else the latest before the end.
        let bound = if start.day.is_some() {
            newest
        } else {
            end.saturating_sub(1)
        };
        (latest(&start, bound)?, end)
    };
    if end <= first {
        return Err("That range ends before it starts.".into());
    }
    Ok(Asked::Between {
        first,
        last: end - 1,
    })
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

/// The seconds of a length such as `90 sec` or `1h 30m`, none where `text` is no length.
fn length(text: &str) -> Option<u64> {
    let mut rest = text.trim();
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
        _ => None,
    }
}

/// A clock time, and the day it names if any.
struct Moment {
    day: Option<Day>,
    /// The time as `HH:MM:SS`, with the offset from UTC a repeated time needs.
    clock: String,
}

enum Day {
    Date(String),
    /// Days since Sunday.
    Weekday(i32),
    Yesterday,
    Today,
}

impl Moment {
    fn of(text: &str) -> Result<Self, String> {
        let mut words = text.split_whitespace().peekable();
        let day = words.peek().and_then(|word| Day::of(word));
        if day.is_some() {
            words.next();
        }
        let time = words.next().ok_or(EXAMPLES)?;
        let mut clock = None;
        let mut offset = None;
        for word in words {
            match word {
                "am" | "pm" if clock.is_none() => clock = Some(clock_text(time, Some(word))?),
                _ if offset.is_none() && word.starts_with(['+', '-']) => offset = Some(word),
                _ => return Err(EXAMPLES.into()),
            }
        }
        let clock = match clock {
            Some(clock) => clock,
            None => clock_text(time, None)?,
        };

        Ok(Self {
            day,
            clock: match offset {
                Some(offset) => format!("{clock} {offset}"),
                None => clock,
            },
        })
    }
}

impl Day {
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
    let on = |days| local_second(&format!("{} {}", day_text(bound, days)?, moment.clock));
    let second = match &moment.day {
        Some(Day::Date(date)) => local_second(&format!("{date} {}", moment.clock))?,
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

/// The first second after `first` that the time of `moment` names.
fn following(moment: &Moment, first: u64) -> Result<u64, String> {
    assert!(moment.day.is_none());
    let second = local_second(&format!("{} {}", day_text(first, 0)?, moment.clock))?;
    if second > first {
        return Ok(second);
    }
    let next = noon(first)? + DAY_SECONDS;
    local_second(&format!("{} {}", day_text(next, 0)?, moment.clock))
}

fn day_start(second: u64, days_before: u64) -> Result<u64, String> {
    local_second(&format!("{} 00:00:00", day_text(second, days_before)?))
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
