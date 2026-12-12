//! The window's buttons and the keys that move between them and step a chart's inspection.

use gpui::{SharedString, Window, div, prelude::*, px, rgb};

/// A button named `label`, which the keyboard reaches by Tab.
pub fn control(label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(label.to_owned()))
        .debug_selector(|| label.to_owned())
        .role(gpui::Role::Button)
        .aria_label(label.to_owned())
        .px(px(9.0))
        .py(px(7.0))
        .rounded(px(5.0))
        .bg(rgb(0x22_25_2b))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus(crate::charts::focus_ring)
        .hover(|style| style.bg(rgb(0x2c_2f_35)))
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
