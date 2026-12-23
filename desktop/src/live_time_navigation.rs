//! Navigation within a recording's retained history.

use gpui::{Context, Div, Entity, Subscription, div, prelude::*, px, rgb};

use crate::chart_axes::{local_parts, utc_offset};
use crate::charts::{BLUE, MUTED};
use crate::live_controls::control;
use crate::live_dashboard::LiveDashboard;
use crate::native_input::{FIELD_BACKGROUND, Field, TextInput};
use crate::time_range::Navigation;

const FORMAT: &str = "YYYY-MM-DD HH:MM:SS";

const LOCAL_FIELD: Field = Field {
    id: "time-local",
    accessibility_id: "time-local",
    label: "Local date and time",
    placeholder: FORMAT,
    hint: FORMAT,
    width: 222.0,
    height: 29.0,
    background: FIELD_BACKGROUND,
};
const WORDS_HINT: &str = "Type a range, such as 2h or 14:00 - 15:30";
/// The board's field, which takes a range in words.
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
    jump: Option<gpui::Task<()>>,
    pub(crate) error: Option<String>,
}

impl LiveDashboard {
    pub(crate) fn prepare_time_navigation(&mut self, cx: &mut Context<Self>) {
        self.native.navigation = None;
        if self.view_window().is_none() {
            return;
        }
        let words = self.board_shown();
        let current = self.pinned_second().or_else(|| self.shown_second());
        let field = cx.new(|cx| {
            let mut field = TextInput::new(if words { WORDS_FIELD } else { LOCAL_FIELD }, cx);
            if let Some(text) = current.filter(|_| !words).and_then(local_text) {
                assert!(field.text.replace(&crate::native_text::Edit {
                    replacement_range: None,
                    text: &text,
                    composition_selection: None,
                    composing: false,
                }));
            }
            field
        });
        let subscription = cx.observe(&field, |page, field, cx| {
            if !page.native.time_menu_open {
                return;
            }
            let submitted = field.update(cx, |field, _| field.submission.take());
            if let Some(text) = submitted {
                if page.board_shown() {
                    let result = page.show_words(&text, cx);
                    page.move_window_done(result, cx);
                } else {
                    page.jump_to_time(cx);
                }
            } else if let Some(navigation) = &mut page.native.navigation {
                navigation.jump = None;
                if navigation.error.take().is_some() {
                    cx.notify();
                }
            }
        });
        self.native.navigation = Some(TimeNavigation {
            field,
            _subscription: subscription,
            jump: None,
            error: None,
        });
    }

    fn jump_to_time(&mut self, cx: &mut Context<Self>) {
        let Some(navigation) = &self.native.navigation else {
            return;
        };
        let result = local_second(&navigation.field.read(cx).text.content).map(Navigation::At);
        self.move_window_to(result, cx);
    }

    fn move_window_to(&mut self, action: Result<Navigation, String>, cx: &mut Context<Self>) {
        match action.and_then(|action| self.navigate_range(action, cx)) {
            Ok(Some(task)) => {
                if let Some(navigation) = &mut self.native.navigation {
                    navigation.jump = Some(cx.spawn(async move |view, cx| {
                        let result = task.await;
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |page, cx| page.move_window_done(result, cx));
                        }
                    }));
                }
            }
            result => self.move_window_done(result.map(|_| ()), cx),
        }
    }

    fn move_window_done(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.native.close_time_menu(),
            Err(error) => {
                if let Some(navigation) = &mut self.native.navigation {
                    navigation.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn time_navigation(&self, cx: &mut Context<Self>) -> Option<Div> {
        let navigation = self.native.navigation.as_ref()?;
        let half = i64::try_from(self.view_window()?.span.div_ceil(2)).ok()?;
        let button = |label: &str, action| {
            control(label)
                .flex_1()
                .text_center()
                .on_click(cx.listener(move |page, _, _, cx| page.move_window_to(Ok(action), cx)))
        };
        let row = || div().flex().gap(px(5.0)).items_center();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .text_size(px(12.0))
                .child(
                    row().justify_between().child("Jump to local time").child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(MUTED))
                            .child(FORMAT),
                    ),
                )
                .child(
                    row().child(navigation.field.clone()).child(
                        control("Go")
                            .flex_1()
                            .text_center()
                            .text_color(rgb(BLUE))
                            .on_click(cx.listener(|page, _, _, cx| page.jump_to_time(cx))),
                    ),
                )
                .children(navigation.error.as_ref().map(|message| {
                    div()
                        .debug_selector(|| "time-error".into())
                        .child(message.clone())
                }))
                .child(
                    row()
                        .child(button("Earlier", Navigation::Pan(-half)))
                        .child(button("Later", Navigation::Pan(half)))
                        .child(button("Previous interval", Navigation::Previous)),
                )
                .child(
                    row()
                        .child(button("Zoom in", Navigation::ZoomIn))
                        .child(button("Zoom out", Navigation::ZoomOut)),
                ),
        )
    }
}

/// Include the offset when the same clock reading would name another instant too.
pub(crate) fn local_text(second: u64) -> Option<String> {
    let parts = local_parts(second)?;
    let mut text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        i64::from(parts.tm_year) + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    );
    if local_second(&text) != Ok(second) {
        text.push(' ');
        text.push_str(&utc_offset(parts.tm_gmtoff));
    }
    Some(text)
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
        [] => Err("This local time or offset does not exist.".into()),
        [(_, first), (_, second), ..] => Err(format!(
            "Repeated time. Add {first} or {second} after the time."
        )),
    }
}

#[test]
fn extended_ranges_accept_the_prefilled_time_at_the_start_of_the_epoch() {
    // The local date can be in 1969. Round trip the first representable instant.
    assert_eq!(local_second(&local_text(0).unwrap()), Ok(0));
}
