use std::ops::Range;

pub const TEXT_BYTES_MAX: usize = 128;

#[derive(Default)]
pub struct Text {
    pub content: String,
    pub selection: Range<usize>,
    pub marked: Option<Range<usize>>,
    pub reversed: bool,
}

/// Where a key takes the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

pub struct Edit<'a> {
    pub replacement_range: Option<Range<usize>>,
    pub text: &'a str,
    pub composition_selection: Option<Range<usize>>,
    pub composing: bool,
}

impl Text {
    pub fn utf8_offset(&self, offset: usize) -> usize {
        let mut count = 0;
        for (index, character) in self.content.char_indices().take(TEXT_BYTES_MAX) {
            if count >= offset {
                return index;
            }

            count += character.len_utf16();
        }

        self.content.len()
    }

    pub fn utf16_offset(&self, offset: usize) -> usize {
        self.content[..offset].encode_utf16().count()
    }

    pub fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.utf8_offset(range.start);
        let end = self.utf8_offset(range.end.max(range.start));
        start..end
    }

    pub fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset(range.start)..self.utf16_offset(range.end)
    }

    pub fn replace(&mut self, edit: &Edit<'_>) -> bool {
        let range = match &edit.replacement_range {
            Some(range) => self.utf8_range(range),
            None => self
                .marked
                .clone()
                .unwrap_or_else(|| self.selection.clone()),
        };
        let retained = self.content.len() - (range.end - range.start);
        if edit.text.len() > TEXT_BYTES_MAX.saturating_sub(retained) {
            return false;
        }

        let end = range.start + edit.text.len();

        self.content.replace_range(range.clone(), edit.text);
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
        if edit.composing {
            if !edit.text.is_empty() {
                self.marked = Some(range.start..end);
            }
            if let Some(selected) = &edit.composition_selection {
                let start = self.utf16_offset(range.start);
                let length = edit.text.encode_utf16().count();

                self.selection = self.utf8_range(
                    &(start + selected.start.min(length)..start + selected.end.min(length)),
                );
            }
        }

        assert!(self.content.len() <= TEXT_BYTES_MAX);
        assert!(self.selection.start <= self.selection.end);
        assert!(self.selection.end <= self.content.len());

        true
    }

    /// Where the next character typed goes, or the end of the selection the keys move.
    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    /// Takes the cursor where `motion` leads, and with `extend` one end of the selection with it.
    pub fn move_cursor(&mut self, motion: Motion, extend: bool) {
        let selection = self.selection.clone();
        if extend {
            let anchor = if self.reversed {
                selection.end
            } else {
                selection.start
            };
            let next = self.move_cursor_from(self.cursor(), motion);
            self.select(anchor.min(next)..anchor.max(next), next < anchor);
            return;
        }

        let next = match motion {
            // An arrow gives up what is selected before it moves.
            Motion::Left if !selection.is_empty() => selection.start,
            Motion::Right if !selection.is_empty() => selection.end,
            Motion::Left | Motion::WordLeft | Motion::Start => {
                self.move_cursor_from(selection.start, motion)
            }
            Motion::Right | Motion::WordRight | Motion::End => {
                self.move_cursor_from(selection.end, motion)
            }
        };
        self.select(next..next, false);
    }

    /// Where `motion` leads from `cursor`.
    fn move_cursor_from(&self, cursor: usize, motion: Motion) -> usize {
        let (before, after) = self.content.split_at(cursor);
        match motion {
            Motion::Left => before
                .char_indices()
                .next_back()
                .map_or(0, |(index, _)| index),
            Motion::Right => after
                .chars()
                .next()
                .map_or(cursor, |character| cursor + character.len_utf8()),
            Motion::WordLeft => {
                let word = before.trim_end_matches(|character| !in_word(character));
                word.trim_end_matches(in_word).len()
            }
            Motion::WordRight => {
                let word = after.trim_start_matches(|character| !in_word(character));
                self.content.len() - word.trim_start_matches(in_word).len()
            }
            Motion::Start => 0,
            Motion::End => self.content.len(),
        }
    }

    /// Selects the word the place `index` lies in or touches.
    pub fn select_word(&mut self, index: usize) {
        let (before, after) = self.content.split_at(index);
        let start = before.trim_end_matches(in_word).len();
        let end = self.content.len() - after.trim_start_matches(in_word).len();
        self.select(start..end, false);
    }

    pub fn select(&mut self, range: Range<usize>, reversed: bool) {
        assert!(range.start <= range.end);
        assert!(range.end <= self.content.len());
        assert!(self.content.is_char_boundary(range.start));
        assert!(self.content.is_char_boundary(range.end));
        self.selection = range;
        self.reversed = reversed;
    }

    /// Selects from `anchor` to `index`, both places in `painted_text`, which a press and the
    /// pointer were over. Whether the text and its places still stand.
    pub fn select_from_geometry(
        &mut self,
        painted_text: &str,
        anchor: usize,
        index: usize,
    ) -> bool {
        if painted_text != self.content {
            return false;
        }

        // The end of the text is a boundary, and any place past it none.
        if !self.content.is_char_boundary(anchor) || !self.content.is_char_boundary(index) {
            return false;
        }

        self.select(anchor.min(index)..anchor.max(index), index < anchor);

        true
    }
}

/// Whether `character` belongs to a word, as a key that moves by words counts them.
fn in_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_ascii_geometry_cannot_split_a_new_emoji_after_native_replacement() {
        // A click can arrive between IME replacement and paint, carrying the old byte index.
        let mut text = Text::default();
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "ab",
            composition_selection: None,
            composing: false
        }));
        assert!(text.replace(&Edit {
            replacement_range: Some(0..2),
            text: "🙂",
            composition_selection: None,
            composing: false
        }));
        assert!(!text.select_from_geometry("ab", 2, 2));
        assert_eq!(text.selection, 4..4);
        assert_eq!(text.utf16_range(&text.selection), 2..2);
        assert!(!text.select_from_geometry("🙂", 2, 2));
        assert!(text.select_from_geometry("🙂", 4, 4));
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "9",
            composition_selection: None,
            composing: false
        }));
        assert_eq!(text.content, "🙂9");
    }

    #[test]
    fn shift_arrows_extend_from_the_active_end_and_plain_arrows_collapse() {
        // Repeated left selection keeps its original anchor, including direction reversal.
        let mut text = Text::default();
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "abc",
            composition_selection: None,
            composing: false
        }));
        text.move_cursor(Motion::Left, true);
        text.move_cursor(Motion::Left, true);
        assert_eq!(text.selection, 1..3);
        assert!(text.reversed);
        text.move_cursor(Motion::Right, true);
        assert_eq!(text.selection, 2..3);
        text.move_cursor(Motion::Left, false);
        assert_eq!(text.selection, 2..2);
        assert!(!text.reversed);
        text.move_cursor(Motion::Right, true);
        text.move_cursor(Motion::Right, false);
        assert_eq!(text.selection, 3..3);
    }

    #[test]
    fn a_word_key_stops_at_the_far_end_of_the_next_word() {
        // Goal: Option with an arrow moves as it does in any field of the Mac, over what lies
        // between two words with the word it leads to.
        // Method: walk a name of three words from its end to its start and back.
        let mut text = typed("Google Chrome-Helper");

        let left = [(); 4].map(|()| {
            text.move_cursor(Motion::WordLeft, false);
            text.cursor()
        });
        let right = [(); 4].map(|()| {
            text.move_cursor(Motion::WordRight, false);
            text.cursor()
        });

        assert_eq!(left, [14, 7, 0, 0]);
        assert_eq!(right, [6, 13, 20, 20]);
    }

    #[test]
    fn a_word_key_starts_from_the_side_of_the_selection_it_leads_to() {
        // Goal: a key without Shift leaves the selection on the side it points to.
        // Method: select the middle word and press Option with each arrow.
        let mut text = typed("one two three");
        text.select(4..7, true);
        text.move_cursor(Motion::WordRight, false);
        assert_eq!(text.selection, 13..13);

        text.select(4..7, false);
        text.move_cursor(Motion::WordLeft, false);

        assert_eq!(text.selection, 0..0);
    }

    #[test]
    fn shift_takes_the_selection_to_either_end_of_the_text() {
        // Goal: Shift and Command with an arrow select all that lies on one side of the cursor.
        // Method: put the cursor between two words and extend to each end in turn.
        let mut text = typed("one two");
        text.select(3..3, false);

        text.move_cursor(Motion::Start, true);
        assert_eq!(text.selection, 0..3);
        assert_eq!(text.cursor(), 0);
        text.move_cursor(Motion::End, true);

        assert_eq!(text.selection, 3..7);
        assert_eq!(text.cursor(), 7);
    }

    #[test]
    fn a_word_is_selected_from_any_place_in_it() {
        // Goal: a second press on a name takes the word under it alone.
        // Method: select from the start, the middle and the end of the word between two others,
        // whose letters take two bytes each.
        for index in [4, 6, 10] {
            let mut text = typed("one éàü two");

            text.select_word(index);

            assert_eq!(text.selection, 4..10, "{index}");
        }
    }

    #[test]
    fn a_drag_selects_from_where_it_was_pressed_to_the_pointer() {
        // Goal: a drag selects whichever way it goes, and never over a text that changed since.
        // Method: drag right, then left past the press, then over a text of other letters.
        let mut text = typed("abcd");

        assert!(text.select_from_geometry("abcd", 1, 3));
        assert_eq!((text.selection.clone(), text.cursor()), (1..3, 3));
        assert!(text.select_from_geometry("abcd", 1, 0));
        assert_eq!((text.selection.clone(), text.cursor()), (0..1, 0));
        assert!(!text.select_from_geometry("wxyz", 1, 3));

        assert_eq!(text.selection, 0..1);
    }

    fn typed(content: &str) -> Text {
        let mut text = Text::default();
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: content,
            composition_selection: None,
            composing: false,
        }));
        text
    }

    #[test]
    fn native_composition_replaces_marked_utf16_range_without_splitting_unicode() {
        // IME updates use UTF16 offsets, including the surrogate pair before the composition.
        let mut text = Text::default();
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "A🙂Z",
            composition_selection: None,
            composing: false
        }));
        assert!(text.replace(&Edit {
            replacement_range: Some(1..3),
            text: "é🙂",
            composition_selection: Some(1..3),
            composing: true
        }));
        assert_eq!(text.content, "Aé🙂Z");
        assert_eq!(text.selection, 3..7);
        assert_eq!(text.marked, Some(1..7));
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "漢",
            composition_selection: Some(1..1),
            composing: true
        }));
        assert_eq!(text.content, "A漢Z");
        assert_eq!(text.selection, 4..4);
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "2",
            composition_selection: None,
            composing: false
        }));
        assert_eq!(text.content, "A2Z");
        assert_eq!(text.marked, None);
    }

    #[test]
    fn oversized_paste_preserves_content_selection_and_composition() {
        // Refusing an external paste must leave the ongoing IME transaction untouched.
        let mut text = Text::default();
        assert!(text.replace(&Edit {
            replacement_range: None,
            text: "漢",
            composition_selection: Some(0..1),
            composing: true
        }));
        assert!(!text.replace(&Edit {
            replacement_range: None,
            text: &"x".repeat(TEXT_BYTES_MAX + 1),
            composition_selection: None,
            composing: false
        }));
        assert_eq!(text.content, "漢");
        assert_eq!(text.selection, 0..3);
        assert_eq!(text.marked, Some(0..3));
    }
}
