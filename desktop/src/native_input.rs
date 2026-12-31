//! Bounded single-line input using GPUI's Apache-2.0 input example's native input contract.

use std::ops::Range;

use gpui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    IntoElement, Pixels, Point, Render, ShapedLine, UTF16Selection, Window, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};

use crate::live_board::ink;
use crate::live_controls::TYPED;
use crate::live_icons::{Icon, icon};
use crate::native_text::{Edit, Motion, Text};
use crate::native_text_keys::{deletion_of, motion_of};

/// The room the text takes between a field's top and bottom.
const TEXT_HEIGHT: f32 = 17.0;
/// What stands behind the text selected.
const SELECTION: u32 = 0x32_46_61;
const CARET_WIDTH: f32 = 1.5;
/// Where the hint of an empty field starts, clear of the caret.
const HINT_LEFT: f32 = 2.5;
/// The button that empties a field, which its text gives room to only while there is some.
const CLEAR_SIZE: f32 = 16.0;
/// The background of a field on a page that is no board.
pub const FIELD_BACKGROUND: u32 = ink::RAISED;

pub struct TextInput {
    pub text: Text,
    pub submission: Option<String>,
    field: Field,
    focus: FocusHandle,
    line: Option<ShapedLine>,
    /// Where the line stands, which starts left of the field once `scrolled`.
    bounds: Option<Bounds<Pixels>>,
    /// How much of the line stands left of the field.
    scrolled: Pixels,
    /// Where in the text the press that still holds the button began.
    pressed_at: Option<usize>,
}

/// What tells one text field from another: its names, what it shows while empty, and its width.
#[derive(Clone, Copy)]
pub struct Field {
    /// The element's id, which tests also find it by.
    pub id: &'static str,
    pub accessibility_id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    /// The text drawn in the empty field, shorter than the placeholder where room is short.
    pub hint: &'static str,
    pub width: f32,
    pub height: f32,
    pub background: u32,
}

impl TextInput {
    pub fn new(field: Field, cx: &mut Context<Self>) -> Self {
        Self {
            text: Text::default(),
            submission: None,
            field,
            focus: cx.focus_handle(),
            line: None,
            bounds: None,
            scrolled: px(0.0),
            pressed_at: None,
        }
    }

    /// Leaves the field holding `text`, as selecting all its text and typing `text` would.
    pub fn replace(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let length = self.text.content.encode_utf16().count();
        self.replace_text_in_range(Some(0..length), text, window, cx);
    }

    /// Takes the keyboard with all its text selected.
    pub fn select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.select(0..self.text.content.len(), false);
        window.focus(&self.focus, cx);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.function || self.text.marked.is_some() {
            return;
        }

        if let Some(motion) = motion_of(keystroke) {
            self.text.move_cursor(motion, keystroke.modifiers.shift);
        } else if let Some(motion) = deletion_of(keystroke) {
            self.delete(motion, window, cx);
        } else {
            match keystroke.unparse().as_str() {
                "enter" | "shift-enter" => self.submission = Some(self.text.content.clone()),
                "cmd-a" => self.text.select(0..self.text.content.len(), false),
                "cmd-c" => self.copy(cx),
                "cmd-x" => {
                    self.copy(cx);
                    self.replace_text_in_range(None, "", window, cx);
                }
                "cmd-v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.replace_text_in_range(None, &text, window, cx);
                    }
                }
                _ => return,
            }
        }

        window.notify_text_selection_changed(&self.focus);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn copy(&self, cx: &Context<Self>) {
        if !self.text.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text.content[self.text.selection.clone()].to_owned(),
            ));
        }
    }

    /// Deletes what is selected, or what `motion` passes over where nothing is.
    fn delete(&mut self, motion: Motion, window: &mut Window, cx: &mut Context<Self>) {
        if self.text.selection.is_empty() {
            self.text.move_cursor(motion, true);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // The hint is fainter than what the user typed, so an empty field never reads as filled.
        let (text, color): (gpui::SharedString, u32) = if self.text.content.is_empty() {
            (self.field.hint.into(), ink::LABEL)
        } else {
            (self.text.content.clone().into(), ink::TEXT)
        };
        let style = window.text_style();
        let run = gpui::TextRun {
            len: text.len(),
            font: style.font(),
            // A deferred menu paints outside the page's inherited text colour.
            color: rgb(color).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, px(11.0), &[run], None);
        let bounds = self.follow_caret(&line, bounds);
        self.paint_selection(&line, &bounds, window);
        let hinted = self.text.content.is_empty();
        let past_caret = if hinted { HINT_LEFT } else { 0.0 };
        if let Err(error) = line.paint(
            bounds.origin + point(px(past_caret), px(0.0)),
            bounds.size.height,
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        ) {
            eprintln!("{} text: {error}", self.field.label);
        }
        if let Some(marked) = &self.text.marked {
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.left() + line.x_for_index(marked.start),
                        bounds.bottom() - px(1.0),
                    ),
                    size(
                        line.x_for_index(marked.end) - line.x_for_index(marked.start),
                        px(1.0),
                    ),
                ),
                rgb(crate::charts::BLUE),
            ));
        }
        self.line = Some(line);
        self.bounds = Some(bounds);
        if self.pressed_at.is_some() {
            // The pointer leaves a field this low within a few points, and still selects.
            let field = cx.entity();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    field.update(cx, |field, cx| field.dragged(event, window, cx));
                }
            });
        }
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, cx.entity()),
            cx,
        );
    }
}

impl TextInput {
    /// Where `line` stands in the field at `bounds`, as little moved as keeps the caret in it.
    fn follow_caret(&mut self, line: &ShapedLine, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let room = (bounds.size.width - px(CARET_WIDTH)).max(px(0.0));
        let caret = if self.text.content.is_empty() {
            px(0.0)
        } else {
            line.x_for_index(self.text.cursor())
        };
        let scrolled = self.scrolled.clamp((caret - room).max(px(0.0)), caret);
        self.scrolled = scrolled.min((line.width - room).max(px(0.0)));
        Bounds::new(
            point(bounds.left() - self.scrolled, bounds.top()),
            bounds.size,
        )
    }

    fn paint_selection(&self, line: &ShapedLine, bounds: &Bounds<Pixels>, window: &mut Window) {
        if !self.focus.is_focused(window) {
            return;
        }
        let selection = &self.text.selection;
        let left = line.x_for_index(selection.start);
        let (width, color) = if selection.is_empty() {
            (px(CARET_WIDTH), ink::TEXT)
        } else {
            (line.x_for_index(selection.end) - left, SELECTION)
        };
        let origin = point(bounds.left() + left, bounds.top());
        let quad = Bounds::new(origin, size(width, bounds.size.height));
        window.paint_quad(fill(quad, rgb(color)));
    }

    fn pressed(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(index) = self.place_under(event.position) else {
            return;
        };
        if !self.select_to(index, index) {
            return;
        }
        self.pressed_at = (event.click_count == 1).then_some(index);
        match event.click_count {
            1 => {}
            2 => self.text.select_word(index),
            _ => self.text.select(0..self.text.content.len(), false),
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    /// Selects from the press to the pointer.
    fn dragged(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.pressed_at else {
            return;
        };
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.pressed_at = None;
            return;
        }
        let Some(index) = self.place_under(event.position) else {
            return;
        };
        if self.select_to(anchor, index) {
            window.notify_text_selection_changed(&self.focus);
            cx.notify();
        }
    }

    /// The place nearest to `position` in what the field draws, which is its hint where it is
    /// empty.
    fn place_under(&self, position: Point<Pixels>) -> Option<usize> {
        let (line, bounds) = (self.line.as_ref()?, self.bounds?);
        Some(line.closest_index_for_x(position.x - bounds.left()))
    }

    /// Selects from `anchor` to `index`, places in what the field draws, unless the text is
    /// another.
    fn select_to(&mut self, anchor: usize, index: usize) -> bool {
        let Some(line) = &self.line else {
            return false;
        };
        self.text
            .select_from_geometry(line.text.as_ref(), anchor, index)
    }

    /// The button that empties the field, which a press leaves with the keyboard.
    fn clear_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.field.id;
        div()
            .id("clear")
            .debug_selector(move || format!("{id}:clear"))
            .role(gpui::Role::Button)
            .aria_label("Clear")
            .flex_shrink_0()
            .size(px(CLEAR_SIZE))
            .mr(px(-4.0))
            .cursor(gpui::CursorStyle::Arrow)
            .text_color(rgb(ink::LABEL))
            .hover(|style| style.text_color(rgb(ink::TEXT)))
            .child(icon(Icon::Close))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|field, _, window, cx| {
                field.replace("", window, cx);
                window.focus(&field.focus, cx);
            }))
    }
}

impl gpui::Focusable for TextInput {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let field = self.field;
        let typed = !self.text.content.is_empty();
        div()
            .id(field.id)
            .debug_selector(move || field.id.into())
            .accessibility_id(field.accessibility_id)
            .role(gpui::Role::TextInput)
            .aria_label(field.label)
            .aria_value(self.text.content.clone())
            .aria_placeholder(field.placeholder)
            .track_focus(&self.focus)
            .key_context(TYPED)
            .tab_stop(true)
            .w(px(field.width))
            .h(px(field.height))
            .flex()
            .items_center()
            .px(px(7.0))
            .rounded(px(5.0))
            .bg(rgb(field.background))
            .cursor(gpui::CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::keyboard))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::pressed))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(TEXT_HEIGHT))
                    .overflow_hidden()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, cx| {
                                entity.update(cx, |this, cx| this.paint(bounds, window, cx));
                            },
                        )
                        .size_full(),
                    ),
            )
            .children(typed.then(|| self.clear_button(cx)))
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.text.utf8_range(&range);
        *actual = Some(self.text.utf16_range(&range));
        Some(self.text.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.text.utf16_range(&self.text.selection),
            reversed: self.text.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.text.select(self.text.utf8_range(&range), false);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.text.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.text
            .marked
            .as_ref()
            .map(|range| self.text.utf16_range(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text.replace(&Edit {
            replacement_range: range,
            text,
            composition_selection: None,
            composing: false,
        }) {
            self.line = None;
            self.bounds = None;
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        } else {
            window.play_system_bell();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text.replace(&Edit {
            replacement_range: range,
            text,
            composition_selection: selected,
            composing: true,
        }) {
            self.line = None;
            self.bounds = None;
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        } else {
            window.play_system_bell();
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.line.as_ref()?;
        if line.text.as_ref() != self.text.content {
            return None;
        }

        let range = self.text.utf8_range(&range);

        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        let line = self.line.as_ref()?;
        if line.text.as_ref() != self.text.content {
            return None;
        }

        Some(
            self.text
                .utf16_offset(line.closest_index_for_x(point.x - bounds.left())),
        )
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx)
            .into_iter()
            .collect()
    }
}
