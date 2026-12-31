//! The one switch for what each point of every graph says of the seconds it stands for.
use gpui::{Context, IntoElement, Window, canvas, deferred, div, prelude::*, px, rgb};

use crate::charts;
use crate::charts::condense::Condense;
use crate::live_board::{MODULE_PADDING, ink};
use crate::live_controls::{Ground, Lit, list_step};
use crate::live_dashboard::LiveDashboard;
use crate::live_icons::{Icon, icon};

const WIDTH: f32 = 292.0;
/// Room for the longest way beside its chevron.
const PICKER_WIDTH: f32 = 124.0;
/// As tall as the two lines of the strip's caption, which it faces across the strip.
const PICKER_HEIGHT: f32 = 30.0;
/// How far the control reaches past its two lines, so that its focus ring doesn't cut into them.
const PICKER_OUTSET: f32 = 3.0;
/// As far as a module's text stands within its edge, so that both end on one line.
const PICKER_PADDING: f32 = MODULE_PADDING;
const MENU_GAP: f32 = 6.0;

impl LiveDashboard {
    /// Has every graph draw `way` from the next read on.
    pub(crate) fn board_condense(&mut self, way: Condense, cx: &mut Context<Self>) {
        self.native.close_time_menu();
        if self.board.condense != way {
            self.board.condense = way;
            self.submit();
        }
        cx.notify();
    }

    fn board_condense_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.native.condense_menu_open;
        self.native.close_time_menu();
        self.native.condense_menu_open = open;
        if open {
            let rows = Condense::ALL.map(|way| (way, cx.focus_handle()));
            for (way, row) in &rows {
                if *way == self.board.condense {
                    window.focus(row, cx);
                }
            }
            self.native.condense_focus = Some(rows.map(|(_, row)| row));
        }
        cx.notify();
    }

    /// Steps through the ways with Up and Down.
    fn board_condense_keyboard(
        &self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rows) = &self.native.condense_focus else {
            return;
        };
        let focused = rows.iter().position(|row| row.is_focused(window));
        if let Some(next) = list_step(event, focused, rows.len()) {
            window.focus(&rows[next], cx);
            cx.stop_propagation();
        }
    }

    /// The control that names the way in use and opens the list of them. It reads as a caption of
    /// the graphs and has no surface of its own at rest, since it is seldom changed. It keeps its
    /// width, so the strip beside it stays as it is whichever way is in use.
    pub(super) fn board_condense_picker(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let trigger = std::rc::Rc::clone(&self.native.condense_picker_bounds);
        let open = self.native.condense_menu_open;
        let button = div()
            .id("board-condense")
            .debug_selector(|| "board-condense".into())
            .role(gpui::Role::Button)
            .aria_label(format!(
                "What each point of a graph shows: {}",
                self.board.condense.name()
            ))
            .aria_expanded(open)
            .relative()
            .w(px(PICKER_WIDTH))
            .h(px(PICKER_HEIGHT + 2.0 * PICKER_OUTSET))
            .my(px(-PICKER_OUTSET))
            .py(px(PICKER_OUTSET))
            .px(px(PICKER_PADDING))
            .flex()
            .flex_col()
            .items_end()
            .rounded(px(6.0))
            .lit(Ground::Window)
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .text_size(px(12.0))
            .line_height(px(PICKER_HEIGHT / 2.0))
            .when(open, |button| button.bg(rgb(ink::RAISED)))
            .on_click(cx.listener(|page, _, window, cx| page.board_condense_toggle(window, cx)))
            .child(
                canvas(move |bounds, _, _| trigger.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(div().text_color(rgb(ink::LABEL)).child("Each point"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .text_color(rgb(ink::VALUE))
                    .child(self.board.condense.name())
                    .child(icon(Icon::Chevron)),
            );
        div()
            .relative()
            .flex_shrink_0()
            .ml(px(12.0 - PICKER_PADDING / 2.0))
            .child(button)
            .children(open.then(|| self.board_condense_menu(cx)))
    }

    fn board_condense_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let picker = std::rc::Rc::clone(&self.native.condense_picker_bounds);
        let rows = Condense::ALL.into_iter().enumerate();
        let rows = rows.map(|(row, way)| {
            let focus = self.native.condense_focus.as_ref();
            self.board_condense_way((way, focus.map(|rows| &rows[row])), cx)
        });
        let list = div()
            .id("board-condense-menu")
            .debug_selector(|| "board-condense-menu".into())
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
            .child(
                div()
                    .px(px(8.0))
                    .pb(px(6.0))
                    .text_size(px(12.0))
                    .text_color(rgb(ink::LABEL))
                    .child("What each point of a graph shows"),
            )
            .on_key_down(cx.listener(|page, event, window, cx| {
                page.board_condense_keyboard(event, window, cx);
            }))
            .children(rows);

        let place = div()
            .absolute()
            // The picker is shorter than the strip it stands beside, whose height its room takes.
            .top(px(PICKER_HEIGHT + MENU_GAP))
            .right_0()
            .child(list);
        deferred(place).with_priority(1)
    }

    fn board_condense_way(
        &self,
        (way, focus): (Condense, Option<&gpui::FocusHandle>),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let chosen = self.board.condense == way;
        div()
            .id(way.word())
            .debug_selector(move || format!("board-condense:{}", way.word()))
            .role(gpui::Role::Button)
            .aria_label(format!("{}. {}", way.name(), way.meaning()))
            .aria_selected(chosen)
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(5.0))
            .focusable()
            .tab_stop(true)
            .when_some(focus, |row, focus| {
                row.track_focus(&focus.clone().tab_stop(true))
            })
            .focus_visible(charts::focus_ring)
            .text_color(rgb(ink::TEXT))
            .map(|row| {
                if chosen {
                    row.bg(rgb(ink::EDGE))
                } else {
                    row.lit(Ground::Raised)
                }
            })
            .on_click(cx.listener(move |page, _, _, cx| page.board_condense(way, cx)))
            .child(way.name())
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(ink::LABEL))
                    .child(way.meaning()),
            )
    }
}
