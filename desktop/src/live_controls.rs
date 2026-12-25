//! The window's buttons and the keys that move between them and step a chart's inspection.

use gpui::{SharedString, Window, div, prelude::*, px, rgb};

use crate::live_board::{MODULE_RADIUS, ink};

/// A surface as the modules of a dashboard have.
pub(crate) fn surface() -> gpui::Div {
    div().rounded(px(MODULE_RADIUS)).bg(rgb(ink::MODULE))
}

/// A line `height` tall of a few parts, each of which stands whole or not at all. One without room
/// beside those before it goes to a line below, which the height hides.
pub(crate) fn whole_parts(height: f32) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .h(px(height))
        .line_height(px(height))
        .overflow_hidden()
        .whitespace_nowrap()
}

/// A button on the page itself, named `label`, which the keyboard reaches by Tab.
pub(crate) fn action(label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(label.to_owned()))
        .debug_selector(|| label.to_owned())
        .role(gpui::Role::Button)
        .aria_label(label.to_owned())
        .h(px(28.0))
        .px(px(10.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.0))
        .bg(rgb(ink::RAISED))
        .focusable()
        .tab_stop(true)
        .focus_visible(crate::charts::focus_ring)
        .hover(|style| style.bg(rgb(ink::SELECTED)))
        .child(label.to_owned())
}

/// Moves the focus to the next control at Tab, or the previous one at Shift-Tab.
pub fn keyboard_navigation(event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut gpui::App) {
    if event.keystroke.key != "tab" {
        return;
    }
    let modifiers = event.keystroke.modifiers;
    if modifiers.control {
        return;
    }
    if modifiers.alt {
        return;
    }
    if modifiers.platform {
        return;
    }
    if modifiers.function {
        return;
    }
    if modifiers.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    window.prevent_default();
    cx.stop_propagation();
}

/// The step an unmodified Left or Right arrow moves a chart's inspection by.
pub fn keyboard_step(event: &gpui::KeyDownEvent) -> Option<i64> {
    if event.keystroke.modifiers.modified() {
        return None;
    }
    match event.keystroke.key.as_str() {
        "left" => Some(-1),
        "right" => Some(1),
        _ => None,
    }
}
