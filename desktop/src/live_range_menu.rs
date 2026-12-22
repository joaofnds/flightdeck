use gpui::{AnyElement, Context, Div, IntoElement, div, prelude::*, px, rgb};

use crate::charts::{self, BLUE, TEXT};
use crate::live_dashboard::LiveDashboard;
use crate::time_range::Range;

const SELECTED: u32 = 0x0057_94f2;
const RAISED: u32 = 0x002c_2f35;

impl LiveDashboard {
    /// What the picker reads: the stretch the charts show.
    pub(crate) fn range_label(&self) -> String {
        if self.board_shown() && self.shows_everything() {
            return "Whole recording".into();
        }

        let (range, anchor) = (self.displayed_range(), self.picker_anchor());
        if self.board_shown() && self.displayed_pause() {
            return range.length_label(&anchor);
        }
        range.label(&anchor)
    }

    /// The buttons beside the picker: back to the last 15 minutes while zoomed, and to the
    /// latest reading while paused.
    pub(crate) fn range_buttons(&self, latest: AnyElement, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(4.0))
            .children(self.range_resets().then(|| self.reset_button(cx)))
            .child(latest)
    }

    /// Whether the page shows the control that goes back to the last 15 minutes, which it does
    /// while it shows any other range.
    pub(crate) fn range_resets(&self) -> bool {
        self.displayed_range() != self.range_filled(Range::History)
    }

    fn reset_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = "Reset range";
        let destination = Range::History.label(&self.picker_anchor());
        div()
            .id("time-reset")
            .debug_selector(|| format!("time-reset:{label}"))
            .role(gpui::Role::Button)
            .aria_label(format!("{label} ({destination})"))
            .flex()
            .items_center()
            .min_h(px(44.0))
            .px(px(12.0))
            .rounded(px(5.0))
            .bg(rgb(charts::PANEL))
            .border_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .hover(|style| style.bg(rgb(RAISED)))
            .on_click(cx.listener(|this, _, _, cx| this.reset_range(cx)))
            .child(label)
    }

    /// The quick ranges and a custom number of minutes.
    pub(crate) fn range_choices(&self, cx: &mut Context<Self>) -> Div {
        let reach = self.range_reach_seconds();
        let mut choices = div().flex().gap(px(4.0));
        if reach > crate::time_range::LOADED_SECONDS {
            choices = choices.flex_wrap();
        } else {
            choices = choices.flex_col();
        }
        for minutes in crate::time_range::quick_minutes(reach) {
            choices = choices.child(self.quick_range(minutes, cx));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(choices)
            .child(self.custom_range(cx))
    }

    fn quick_range(&self, minutes: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let range = Range::minutes(minutes);
        // A range past what the page reaches back shows as much as it reaches, so the choice of
        // that is the one ticked.
        let chosen = self.displayed_range().shown(self.range_reach_seconds()) == range;
        div()
            .id(gpui::SharedString::from(format!("range-{minutes}")))
            .debug_selector(move || format!("time-range-{minutes}m"))
            .role(gpui::Role::Button)
            .aria_label(range.label(&self.picker_anchor()))
            .when(
                self.range_reach_seconds() > crate::time_range::LOADED_SECONDS,
                |item| item.w(px(144.0)),
            )
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(44.0))
            .p(px(8.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .hover(|style| style.bg(rgb(RAISED)))
            .when(chosen, |item| {
                item.bg(charts::alpha(SELECTED, 0.15)).text_color(rgb(BLUE))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.native.close_time_menu();
                this.set_range(range, cx);
            }))
            .child(range.label(&self.picker_anchor()))
            .children(chosen.then(|| {
                div()
                    .debug_selector(|| "time-range-ticked".into())
                    .child("✓")
            }))
    }

    fn custom_range(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let minutes = self.range_custom_minutes();
        div()
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(44.0))
            .p(px(8.0))
            .child("Custom")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(Self::step_button("time-custom-less", "−", -1, cx))
                    .child(
                        div()
                            .min_w(px(56.0))
                            .text_center()
                            .child(format!("{minutes} min")),
                    )
                    .child(Self::step_button("time-custom-more", "+", 1, cx)),
            )
    }

    fn step_button(
        label: &'static str,
        glyph: &'static str,
        minutes_delta: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(label)
            .debug_selector(|| label.into())
            .role(gpui::Role::Button)
            .aria_label(label)
            .flex()
            .items_center()
            .justify_center()
            .size(px(32.0))
            .rounded(px(5.0))
            .bg(rgb(RAISED))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.range_custom_step(minutes_delta, cx);
            }))
            .child(glyph)
    }

    /// Shows `minutes_delta` minutes more than the picker's custom range reads, and never under
    /// one minute.
    pub(crate) fn range_custom_step(&mut self, minutes_delta: i64, cx: &mut Context<Self>) {
        let minutes = self.range_custom_minutes();
        let stepped = minutes.saturating_add_signed(minutes_delta).max(1);

        self.set_range(Range::minutes(stepped), cx);
    }

    /// The minutes the picker's custom range reads, those the charts show.
    pub(crate) fn range_custom_minutes(&self) -> u64 {
        crate::time_range::whole_minutes(self.picker_window())
    }

    /// The seconds the picker reads, the charts' own, or the range laid against second 0 until
    /// the page has a reading.
    fn picker_window(&self) -> crate::chart_axes::TimeWindow {
        self.view_window()
            .unwrap_or_else(|| self.displayed_range().window(&self.picker_anchor()))
    }

    /// What the picker lays the range against, which is second 0 until the page has a reading.
    fn picker_anchor(&self) -> crate::time_range::Anchor {
        if let Some(window) = self.pending_window() {
            let last = window.first + window.span - 1;
            return crate::time_range::Anchor {
                selected: last,
                context_last: last,
                reach_seconds: self.range_reach_seconds(),
            };
        }
        self.range_anchor().unwrap_or(crate::time_range::Anchor {
            selected: 0,
            context_last: 0,
            reach_seconds: self.range_reach_seconds(),
        })
    }
}
