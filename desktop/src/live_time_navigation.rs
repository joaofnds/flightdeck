//! Navigation within a recording's retained history.

use gpui::{App, Context, Entity, Subscription, prelude::*};

use crate::chart_axes::{local_parts, utc_offset};
use crate::live_dashboard::LiveDashboard;
use crate::native_input::{FIELD_BACKGROUND, Field, TextInput};

const FORMAT: &str = "YYYY-MM-DD HH:MM:SS";

const WORDS_HINT: &str = "Type a range, such as 2h or 14:00 - 15:30";
/// The field that takes a range in words.
const WORDS_FIELD: Field = Field {
    id: "range-words",
    accessibility_id: "range-words",
    label: "Range",
    placeholder: WORDS_HINT,
    hint: WORDS_HINT,
    width: 296.0,
    height: 29.0,
    background: FIELD_BACKGROUND,
};

pub(crate) struct TimeNavigation {
    pub(crate) field: Entity<TextInput>,
    _subscription: Subscription,
    pub(crate) error: Option<String>,
    /// The row of the list the arrow keys moved to since the words last changed.
    pub(crate) choice: Option<usize>,
    /// The words the list last answered.
    answered: String,
}

impl TimeNavigation {
    /// The words in the field, as `asked_range` reads them.
    pub(crate) fn words(&self, cx: &App) -> String {
        self.field.read(cx).text.content.trim().to_lowercase()
    }
}

impl LiveDashboard {
    pub(crate) fn prepare_time_navigation(&mut self, cx: &mut Context<Self>) {
        self.native.navigation = None;
        if self.view_window().is_none() {
            return;
        }
        let field = cx.new(|cx| TextInput::new(WORDS_FIELD, cx));
        let subscription = cx.observe(&field, |page, field, cx| {
            if !page.native.time_menu_open {
                return;
            }
            let submitted = field.update(cx, |field, _| field.submission.take());
            if submitted.is_some() {
                page.board_ranges_submit(cx);
            } else if let Some(navigation) = &mut page.native.navigation {
                let words = navigation.words(cx);
                if navigation.answered != words {
                    navigation.answered = words;
                    navigation.choice = None;
                    navigation.error = None;
                    cx.notify();
                }
            }
        });
        self.native.navigation = Some(TimeNavigation {
            field,
            _subscription: subscription,
            error: None,
            choice: None,
            answered: String::new(),
        });
    }
}

/// A wall time can be skipped or repeated. Try the offsets on both sides of the
/// date and keep only those that round trip through the Mac's time zone.
pub(crate) fn local_second(text: &str) -> Result<u64, String> {
    let mut words = text.split_whitespace();
    let invalid = || format!("Use {FORMAT}.");
    let date = words
        .next()
        .filter(|date| date.is_ascii())
        .ok_or_else(invalid)?;
    // West of UTC the first instant the file can name falls on the previous local day.
    let day = if date == "1969-12-31" {
        -1
    } else {
        let day = recording_files::names::day_of_date(date).map_err(|_| invalid())?;
        i64::try_from(day).map_err(|_| invalid())?
    };
    let time = words.next().ok_or_else(invalid)?;
    let offset = words.next();
    if words.next().is_some() {
        return Err(invalid());
    }
    let mut clock = time.split(':');
    let mut part = |limit| {
        clock
            .next()
            .filter(|pair| pair.len() == 2 && pair.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|pair| pair.parse::<i64>().ok())
            .filter(|&value| value < limit)
            .ok_or_else(invalid)
    };
    let local = day * 86_400 + part(24)? * 3600 + part(60)? * 60 + part(60)?;
    if clock.next().is_some() {
        return Err(invalid());
    }
    let mut matches = Vec::new();
    for nearby in [local - 86_400, local, local + 86_400] {
        let Some(parts) = local_parts(u64::try_from(nearby).unwrap_or_default()) else {
            continue;
        };
        let shift = parts.tm_gmtoff;
        let Ok(second) = u64::try_from(local - shift) else {
            continue;
        };
        if local_parts(second).is_some_and(|actual| actual.tm_gmtoff == shift) {
            let zone = utc_offset(shift);
            if offset.is_none_or(|value| value == zone) {
                matches.push((second, zone));
            }
        }
    }
    matches.sort_unstable();
    matches.dedup();
    match matches.as_slice() {
        [(second, _)] => Ok(*second),
        [] => Err("No clock here showed that time.".into()),
        [(_, first), (_, second), ..] => Err(format!(
            "The clocks showed that time twice. Add {first} or {second} after it."
        )),
    }
}

#[test]
fn a_time_in_an_offset_the_mac_never_had_is_refused() {
    // Goal: a person who types a time no clock here showed is told so in plain words.
    // Method: name a noon with an offset that no time zone has.
    let answer = local_second("2026-06-01 12:00:00 +2359");

    assert_eq!(answer, Err("No clock here showed that time.".to_owned()));
}

#[test]
fn a_range_accepts_the_first_second_of_the_epoch() {
    // The local date can be in 1969. Read back the first representable instant.
    let parts = local_parts(0).unwrap();
    let text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    );

    assert_eq!(local_second(&text), Ok(0));
}
