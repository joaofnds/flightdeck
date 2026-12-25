//! The board's list of ranges: a field that takes a range in words over the common ones.
use gpui::{Context, Focusable, IntoElement, Window, deferred, div, prelude::*, px, rgb};

use crate::charts;
use crate::live_board::ink;
use crate::live_dashboard::{LiveDashboard, Move};
use crate::time_range::Range;

const WIDTH: f32 = 312.0;
const ROW_HEIGHT: f32 = 30.0;
/// The ranges the list names, each with the words that ask for it in the field.
const CHOICES: [(&str, &str, u64); 7] = [
    ("Last minute", "1m", 60),
    ("Last 5 minutes", "5m", 300),
    ("Last 15 minutes", "15m", 900),
    ("Last 30 minutes", "30m", 1_800),
    ("Last hour", "1h", 3_600),
    ("Last 4 hours", "4h", 14_400),
    ("Last 12 hours", "12h", 43_200),
];

impl LiveDashboard {
    /// Opens the list with its field ready for words, or closes it.
    pub(crate) fn board_ranges_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_time_menu(cx);
        if let Some(navigation) = &self.native.navigation {
            window.focus(&navigation.field.focus_handle(cx), cx);
        }
    }

    pub(crate) fn board_ranges(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.native.time_menu_open {
            return None;
        }
        let picker = std::rc::Rc::clone(&self.native.time_picker_bounds);
        let navigation = self.native.navigation.as_ref();
        let error = navigation.and_then(|navigation| navigation.error.clone());
        let whole = self.whole_recording().map_or(0, |window| window.span);
        let choices = CHOICES
            .into_iter()
            .take_while(|(_, _, seconds)| *seconds < whole)
            .map(|(name, short, seconds)| self.board_range(name, short, Some(seconds), cx));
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
            .children(error.map(|error| {
                div()
                    .id("board-ranges-error")
                    .debug_selector(|| "board-ranges-error".into())
                    .role(gpui::Role::Alert)
                    .aria_label(error.clone())
                    .px(px(8.0))
                    .pt(px(6.0))
                    .text_size(px(12.0))
                    .text_color(rgb(charts::ORANGE))
                    .child(error)
            }))
            .child(div().h(px(6.0)))
            .children(choices)
            .child(self.board_range("Whole recording", "all", None, cx));

        let place = div().absolute().top_full().left_0().mt(px(6.0)).child(list);
        Some(deferred(place).with_priority(1))
    }

    /// One range of the list, everything the recording holds where `seconds` is none.
    fn board_range(
        &self,
        name: &'static str,
        short: &'static str,
        seconds: Option<u64>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shown = self.range;
        let chosen = match seconds {
            Some(seconds) => shown == Range::seconds(seconds),
            None => self.shows_everything(),
        };
        div()
            .id(short)
            .debug_selector(move || format!("board-range:{short}"))
            .role(gpui::Role::Button)
            .aria_label(name)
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
            .when(chosen, |row| row.bg(rgb(ink::EDGE)))
            .hover(|style| style.bg(rgb(ink::SELECTED)))
            .on_click(cx.listener(move |page, _, _, cx| {
                page.native.close_time_menu();
                match seconds {
                    Some(seconds) => page.follow_seconds(seconds, cx),
                    None => page.follow_everything(cx),
                }
            }))
            .child(name)
            .child(div().ml_auto().text_color(rgb(ink::LABEL)).child(short))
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
        let step = match (event.keystroke.key.as_str(), modifiers.platform) {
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
