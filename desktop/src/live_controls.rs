//! The window's buttons and the keys that move between them and step a chart's inspection.

use gpui::{SharedString, Window, div, prelude::*, px, rgb};

use crate::live_board::{MODULE_RADIUS, ink};

/// What a control stands on, which it is one shade lighter than under the pointer and two while it
/// is pressed. One that is picked stays as light as a pressed one, so none beside it looks more so.
#[derive(Clone, Copy)]
pub(crate) enum Ground {
    Window,
    Module,
    Raised,
}

impl Ground {
    const fn lights(self) -> [u32; 2] {
        match self {
            Self::Window => [ink::MODULE, ink::RAISED],
            Self::Module => [ink::RAISED, ink::SELECTED],
            Self::Raised => [ink::SELECTED, ink::EDGE],
        }
    }
}

/// How a control answers the pointer.
pub(crate) trait Lit: gpui::StatefulInteractiveElement {
    fn lit(self, ground: Ground) -> Self {
        let [hovered, pressed] = ground.lights();
        self.hover(|style| style.bg(rgb(hovered)))
            .active(|style| style.bg(rgb(pressed)))
    }

    /// As `lit`, for one whose words are quiet until the pointer is on it.
    fn lit_words(self, ground: Ground) -> Self {
        let [hovered, pressed] = ground.lights();
        self.hover(|style| style.bg(rgb(hovered)).text_color(rgb(ink::TEXT)))
            .active(|style| style.bg(rgb(pressed)).text_color(rgb(ink::TEXT)))
    }
}

impl<Control: gpui::StatefulInteractiveElement> Lit for Control {}

/// What a name with too little room loses.
pub(crate) trait NameCut: Styled {
    /// Cuts the middle of a name out, as Finder does, since the helpers of one App and the builds
    /// of one program differ at the end of theirs.
    fn name_cut(self) -> Self {
        self.overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
    }
}

impl NameCut for gpui::Div {}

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
        .lit(Ground::Raised)
        .child(label.to_owned())
}

/// The context of a field, which takes the keys as text.
pub(crate) const TYPED: &str = "Typed";
/// The context of a list whose rows Up and Down step through, and which leaves the page any other
/// key.
pub(crate) const STEPPED: &str = "Stepped";

/// Whether the keyboard is in an element of `context`.
pub(crate) fn context_focused(context: &str, window: &Window) -> bool {
    let contexts = window.context_stack();
    contexts.iter().any(|each| each.contains(context))
}

/// Whether the key moves the focus, as Tab does alone or with Shift.
pub(crate) fn keyboard_navigates(event: &gpui::KeyDownEvent) -> bool {
    let modifiers = event.keystroke.modifiers;
    let modified = modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
    event.keystroke.key == "tab" && !modified
}

/// Moves the focus to the next control at Tab, or the previous one at Shift-Tab.
pub fn keyboard_navigation(event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut gpui::App) {
    if !keyboard_navigates(event) {
        return;
    }
    if event.keystroke.modifiers.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    window.prevent_default();
    cx.stop_propagation();
}

/// The row of a list of `count` that Up or Down leads to from the row `from`, or from outside the
/// list. Past either end it goes on at the other. None for any other key.
pub(crate) fn list_step(
    event: &gpui::KeyDownEvent,
    from: Option<usize>,
    count: usize,
) -> Option<usize> {
    if count == 0 || event.keystroke.modifiers.modified() {
        return None;
    }
    let next = match (event.keystroke.key.as_str(), from) {
        ("down", None) => 0,
        ("down", Some(from)) => (from + 1) % count,
        ("up", None | Some(0)) => count - 1,
        ("up", Some(from)) => from - 1,
        _ => return None,
    };
    Some(next)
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
