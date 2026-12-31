//! The keys that move and delete in a text field, as every field of macOS takes them.
use gpui::Keystroke;

use crate::native_text::Motion;

/// Where `keystroke` takes the cursor. Shift, which selects on the way, changes nothing here.
pub fn motion_of(keystroke: &Keystroke) -> Option<Motion> {
    match without_shift(keystroke).as_str() {
        "left" | "ctrl-b" => Some(Motion::Left),
        "right" | "ctrl-f" => Some(Motion::Right),
        "alt-left" => Some(Motion::WordLeft),
        "alt-right" => Some(Motion::WordRight),
        "home" | "cmd-left" | "ctrl-a" => Some(Motion::Start),
        "end" | "cmd-right" | "ctrl-e" => Some(Motion::End),
        _ => None,
    }
}

/// How far from the cursor `keystroke` deletes where nothing is selected.
pub fn deletion_of(keystroke: &Keystroke) -> Option<Motion> {
    match without_shift(keystroke).as_str() {
        "backspace" | "ctrl-h" => Some(Motion::Left),
        "delete" | "ctrl-d" => Some(Motion::Right),
        "alt-backspace" => Some(Motion::WordLeft),
        "alt-delete" => Some(Motion::WordRight),
        "cmd-backspace" => Some(Motion::Start),
        "ctrl-k" => Some(Motion::End),
        _ => None,
    }
}

fn without_shift(keystroke: &Keystroke) -> String {
    let mut keystroke = keystroke.clone();
    keystroke.modifiers.shift = false;
    keystroke.unparse()
}
