//! The board's list of ranges: a field that takes a range in words over the common ones.
use gpui::{
    Context, Focusable, IntoElement, SharedString, Window, deferred, div, prelude::*, px, rgb,
};

use crate::chart_axes::{TO_SECOND_MAX, clock_dated, stretch_text};
use crate::charts;
use crate::live_board::ink;
use crate::live_board_bar::{board_span_text, today_or};
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::{LiveDashboard, Move};
use crate::range_words::Asked;
use crate::time_range::Range;

const WIDTH: f32 = 312.0;
const ROW_HEIGHT: f32 = 30.0;
/// The ranges the list names, each with the words that ask for it in the field.
const PRESETS: [(&str, &str, u64); 10] = [
    ("Last minute", "1m", 60),
    ("Last 5 minutes", "5m", 300),
    ("Last 15 minutes", "15m", 900),
    ("Last 30 minutes", "30m", 1_800),
    ("Last hour", "1h", 3_600),
    ("Last 4 hours", "4h", 14_400),
    ("Last 12 hours", "12h", 43_200),
    ("Last day", "1d", 86_400),
    ("Last 3 days", "3d", 3 * 86_400),
    ("Last 7 days", "7d", 7 * 86_400),
];

/// What the open list offers for the words in its field.
pub(crate) struct RangeChoices {
    pub(crate) rows: Vec<RangeChoice>,
    /// The row Return takes.
    pub(crate) chosen: Option<usize>,
    /// Why the words name no range, where no row stands for them.
    pub(crate) refused: Option<String>,
}

/// One range of the list.
pub(crate) struct RangeChoice {
    /// What a press on the row finds it by.
    id: &'static str,
    pub(crate) name: String,
    /// The words that ask for the range, or the times it covers where the user typed those.
    pub(crate) aside: String,
    asked: Asked,
}

impl RangeChoice {
    /// Whether `words`, in lower case, begin what asks for the range or stand in its name.
    fn answers(&self, words: &str) -> bool {
        self.aside.starts_with(words) || self.name.to_lowercase().contains(words)
    }
}

impl LiveDashboard {
    /// Opens the list with its field ready for words, or closes it.
    pub(crate) fn board_ranges_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_time_menu(cx);
        if let Some(navigation) = &self.native.navigation {
            window.focus(&navigation.field.focus_handle(cx), cx);
        }
    }

    /// The rows of the open list: every range it knows by name, or the one the typed words mean
    /// over those they could go on to name.
    pub(crate) fn board_range_choices(&self, cx: &gpui::App) -> RangeChoices {
        let navigation = self.native.navigation.as_ref();
        let words = navigation.map_or_else(String::new, |navigation| navigation.words(cx));
        let pointed = navigation.and_then(|navigation| navigation.choice);
        let mut rows = self.board_range_presets();
        if words.is_empty() {
            let shown = rows
                .iter()
                .position(|row| self.board_range_shown(row.asked));
            return RangeChoices {
                chosen: pointed.or(shown),
                rows,
                refused: None,
            };
        }

        let meant = self.words_asked(&words);
        rows.retain(|row| meant != Ok(row.asked) && row.answers(&words));
        let refused = match meant {
            Ok(asked) => {
                rows.insert(0, self.board_range_meant(asked));
                None
            }
            Err(refused) => rows.is_empty().then_some(refused),
        };
        RangeChoices {
            chosen: pointed.or(Some(0)).filter(|row| *row < rows.len()),
            rows,
            refused,
        }
    }

    /// The ranges shorter than the recording, and the whole of it.
    fn board_range_presets(&self) -> Vec<RangeChoice> {
        let whole = self.whole_recording().map_or(0, |window| window.span);
        let shorter = PRESETS.into_iter();
        let shorter = shorter.take_while(|(_, _, seconds)| *seconds < whole);
        let shorter = shorter.map(|(name, short, seconds)| (name, short, Asked::Past(seconds)));
        shorter
            .chain([("Whole recording", "all", Asked::Everything)])
            .map(|(name, short, asked)| RangeChoice {
                id: short,
                name: name.into(),
                aside: short.into(),
                asked,
            })
            .collect()
    }

    /// The row of what typed words mean, which says the times they come to.
    fn board_range_meant(&self, asked: Asked) -> RangeChoice {
        let mut presets = self.board_range_presets().into_iter();
        if let Some(preset) = presets.find(|preset| preset.asked == asked) {
            return preset;
        }
        let anchor = self.picker_anchor();
        let (oldest, newest) = self
            .whole_recording()
            .map_or((0, 0), |whole| (whole.first, whole.first + whole.span - 1));
        let today = today_or(newest);
        let long = |seconds| Range::seconds(seconds).length_label(&anchor, today);
        let (name, aside) = match asked {
            Asked::Everything => ("Whole recording".into(), "all".into()),
            Asked::Past(seconds) => {
                let first = (newest + 1).saturating_sub(seconds);
                let first = first.max(oldest);
                let to_second = seconds <= TO_SECOND_MAX;
                let times = stretch_text(first, None, today, to_second);
                (Range::seconds(seconds).label(&anchor, today), times)
            }
            Asked::Between { first, last } => {
                (board_span_text(&(first..last + 1)), long(last + 1 - first))
            }
            Asked::At(second) => {
                let time = clock_dated(second, today, second % 60 != 0);
                let span = self.view_window().map_or(1, |window| window.span);
                (format!("Around {time}"), long(span))
            }
        };
        RangeChoice {
            id: "words",
            name,
            aside,
            asked,
        }
    }

    /// Whether the charts show what `asked` names.
    fn board_range_shown(&self, asked: Asked) -> bool {
        match asked {
            Asked::Past(seconds) => {
                self.range == Range::seconds(seconds) && !self.shows_everything()
            }
            Asked::Everything => self.shows_everything(),
            Asked::Between { .. } | Asked::At(_) => false,
        }
    }

    /// Shows the range Return takes and closes the list, or says why the words name none.
    pub(crate) fn board_ranges_submit(&mut self, cx: &mut Context<Self>) {
        let choices = self.board_range_choices(cx);
        if let (Some(refused), Some(navigation)) = (choices.refused, &mut self.native.navigation) {
            navigation.error = Some(refused);
            cx.notify();
            return;
        }
        let chosen = choices.chosen.map(|row| choices.rows[row].asked);
        self.board_range_take(chosen, cx);
    }

    fn board_range_take(&mut self, asked: Option<Asked>, cx: &mut Context<Self>) {
        self.native.close_time_menu();
        if let Some(asked) = asked {
            self.show_asked(asked, cx);
        }
        cx.notify();
    }

    /// Has the arrow keys move what Return takes, past either end to the other.
    fn board_ranges_keyboard(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let choices = self.board_range_choices(cx);
        let count = choices.rows.len();
        let next = match (event.keystroke.key.as_str(), choices.chosen) {
            _ if count == 0 || event.keystroke.modifiers.modified() => return,
            ("down", None) => 0,
            ("down", Some(chosen)) => (chosen + 1) % count,
            ("up", None | Some(0)) => count - 1,
            ("up", Some(chosen)) => chosen - 1,
            _ => return,
        };
        if let Some(navigation) = &mut self.native.navigation {
            navigation.choice = Some(next);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn board_ranges(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.native.time_menu_open {
            return None;
        }
        let picker = std::rc::Rc::clone(&self.native.time_picker_bounds);
        let navigation = self.native.navigation.as_ref();
        let error = navigation.and_then(|navigation| navigation.error.clone());
        let choices = self.board_range_choices(cx);
        let hint = choices.refused.filter(|_| error.is_none());
        let chosen = choices.chosen;
        let rows = choices.rows.into_iter().enumerate();
        let rows = rows.map(|(row, choice)| Self::board_range(choice, chosen == Some(row), cx));
        let list = div()
            .id("board-ranges")
            .debug_selector(|| "board-ranges".into())
            .occlude()
            .w(px(WIDTH))
            .p(px(8.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(rgb(ink::RAISED))
            .border_1()
            .border_color(rgb(ink::EDGE))
            .shadow_lg()
            .on_key_down(cx.listener(|page, event, _, cx| page.board_ranges_keyboard(event, cx)))
            .on_mouse_down_out(
                cx.listener(move |page, event: &gpui::MouseDownEvent, _, cx| {
                    // The picker toggles on click. Closing here would reopen it on release.
                    if !picker.get().contains(&event.position) {
                        page.native.close_time_menu();
                        cx.notify();
                    }
                }),
            )
            .children(navigation.map(|navigation| navigation.field.clone()))
            .child(div().h(px(6.0)))
            .children(error.map(|error| {
                Self::board_ranges_note("board-ranges-error", error, charts::ORANGE)
                    .role(gpui::Role::Alert)
            }))
            .children(
                hint.map(|hint| Self::board_ranges_note("board-ranges-hint", hint, ink::LABEL)),
            )
            .children(rows);

        let place = div().absolute().top_full().left_0().mt(px(6.0)).child(list);
        Some(deferred(place).with_priority(1))
    }

    /// What the list says in place of its rows, as tall as one of them.
    fn board_ranges_note(id: &'static str, note: String, color: u32) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .aria_label(note.clone())
            .min_h(px(ROW_HEIGHT))
            .px(px(8.0))
            .flex()
            .items_center()
            .text_size(px(12.0))
            .text_color(rgb(color))
            .child(note)
    }

    /// One range of the list, which `chosen` marks as the one Return takes.
    fn board_range(
        choice: RangeChoice,
        chosen: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let RangeChoice {
            id,
            name,
            aside,
            asked,
        } = choice;
        let name = SharedString::from(name);
        div()
            .id(id)
            .debug_selector(move || format!("board-range:{id}"))
            .role(gpui::Role::Button)
            .aria_label(name.clone())
            .aria_selected(chosen)
            .h(px(ROW_HEIGHT))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .text_color(rgb(ink::TEXT))
            .map(|row| {
                if chosen {
                    row.bg(rgb(ink::EDGE))
                } else {
                    row.lit(Ground::Raised)
                }
            })
            .on_hover(cx.listener(move |page, over: &bool, _, cx| {
                if *over {
                    page.files_ahead_range(asked, cx);
                } else {
                    page.files_ahead_let_go();
                }
            }))
            .on_click(cx.listener(move |page, _, _, cx| page.board_range_take(Some(asked), cx)))
            .child(name)
            .child(div().ml_auto().text_color(rgb(ink::LABEL)).child(aside))
    }

    /// The keys that move the board through time, wherever nothing else takes them.
    pub(crate) fn board_keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.board_shown() || self.native.menu_open() || self.chart_inspector.is_some() {
            return;
        }
        if event.keystroke.unparse() == "cmd-f" && self.board_find_focus(window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let find = self.board.table.find.as_ref();
        if find.is_some_and(|find| find.focus_handle(cx).is_focused(window)) {
            return;
        }
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.function {
            return;
        }
        if self.edit_keyboard(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let key = event.keystroke.key.as_str();
        let pause = match key {
            // A control that has the focus takes a space as a press on it.
            "space" => self.page_focused(window, cx),
            "escape" => self.displayed_pause(),
            _ => false,
        };
        if pause && !modifiers.modified() {
            self.pause(cx);
            // A clicked button waits for the key to come up, and forgets it once the focus moved.
            if let Some(focus) = window.focused(cx) {
                window.blur(cx);
                window.focus(&focus, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let step = match (key, modifiers.platform) {
            ("z", true) if modifiers.shift => Some(Move::Forward),
            ("z", true) => Some(Move::Back),
            ("left", false) => Some(Move::Earlier),
            ("right", false) => Some(Move::Later),
            ("-", false) => Some(Move::Wider),
            ("+" | "=", false) => Some(Move::Narrower),
            ("t", false) => None,
            _ => return,
        };
        match step {
            Some(step) => self.time_move(step, cx),
            None => self.board_ranges_toggle(window, cx),
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
