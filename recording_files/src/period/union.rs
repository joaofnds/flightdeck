//! The union of the Apps, or process groups, a build's inputs name, sorted by key and bounded
//! by key count and name bytes (docs/recording-format.md, The tables' rows are capped), in room
//! taken once, so the collector merges an hour's or a day's tables without allocating.
use std::cmp::Ordering;
use std::ops::Range;

use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};

#[cfg(test)]
mod tests;

/// A key of the union: an App's kind and key, and for a process group its executable's name,
/// each a range of the union's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnionKey {
    pub kind: KeyKind,
    pub app: Range<u32>,
    pub name: Range<u32>,
}

pub(crate) struct KeyUnion {
    keys: Vec<UnionKey>,
    text: Vec<u8>,
    keys_max: usize,
    text_max: usize,
    /// The keys an insert found no room for, once for each input that named one.
    pub left_out: u64,
}

/// A union's room: the most keys it holds, and the most bytes of their text.
#[derive(Clone, Copy, Debug)]
pub struct UnionRoom {
    pub keys_max: usize,
    pub text_max: usize,
}

impl KeyUnion {
    pub fn new(room: UnionRoom) -> Self {
        let UnionRoom { keys_max, text_max } = room;
        Self {
            keys: Vec::with_capacity(keys_max),
            text: Vec::with_capacity(text_max),
            keys_max,
            text_max,
            left_out: 0,
        }
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.text.clear();
        self.left_out = 0;
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn keys(&self) -> &[UnionKey] {
        &self.keys
    }

    /// The bytes of `range` of the union's text.
    pub fn text(&self, range: &Range<u32>) -> &[u8] {
        &self.text[usize_from_u32(range.start)..usize_from_u32(range.end)]
    }

    fn order(&self, key: &UnionKey, (kind, app, name): (KeyKind, &[u8], &[u8])) -> Ordering {
        key.kind
            .cmp(&kind)
            .then_with(|| self.text(&key.app).cmp(app))
            .then_with(|| self.text(&key.name).cmp(name))
    }

    /// The row of the key, if the union holds it.
    pub fn find(&self, key: (KeyKind, &[u8], &[u8])) -> Option<usize> {
        self.keys
            .binary_search_by(|kept| self.order(kept, key))
            .ok()
    }

    /// Adds the key where the union lacks it and has room for it, and counts it as left out
    /// where it has none. Returns whether the union holds the key.
    pub fn insert(&mut self, (kind, app, name): (KeyKind, &[u8], &[u8])) -> bool {
        let Err(row) = self
            .keys
            .binary_search_by(|kept| self.order(kept, (kind, app, name)))
        else {
            return true;
        };
        let text_room =
            self.text.len().strict_add(app.len()).strict_add(name.len()) <= self.text_max;
        if self.keys.len() == self.keys_max || !text_room {
            self.left_out_add();
            return false;
        }
        let app_start = u32_from_usize(self.text.len());
        self.text.extend_from_slice(app);
        let name_start = u32_from_usize(self.text.len());
        self.text.extend_from_slice(name);
        let end = u32_from_usize(self.text.len());
        self.keys.insert(
            row,
            UnionKey {
                kind,
                app: app_start..name_start,
                name: name_start..end,
            },
        );
        assert!(self.keys.len() <= self.keys_max);
        true
    }

    /// Counts a key the union does not hold, such as a process group of an App it left out.
    pub fn left_out_add(&mut self) {
        self.left_out = self.left_out.strict_add(1);
    }

    /// Keeps the keys whose place `kept` marks and returns how many it dropped. Their names stay
    /// in the text, which the next clear empties.
    pub fn retain(&mut self, kept: &[bool]) -> u64 {
        assert_eq!(kept.len(), self.keys.len());
        let before = self.keys.len();
        let mut row = 0_usize;
        self.keys.retain(|_| {
            let keep = kept[row];
            row = row.strict_add(1);
            keep
        });
        u64_from_usize(before.strict_sub(self.keys.len()))
    }
}
