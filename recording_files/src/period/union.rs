//! The union of the Apps, or process groups, a build's inputs name, sorted by key and bounded
//! by key count and name bytes (docs/recording-format.md, The tables' rows are capped), in room
//! taken once, so the collector merges an hour's or a day's tables without allocating.
use std::cmp::Ordering;
use std::ops::Range;

use crate::apps::KeyKind;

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

impl KeyUnion {
    pub fn new(keys_max: usize, text_max: usize) -> Self {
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
        let wide = |value: u32| usize::try_from(value).unwrap_or(usize::MAX);
        &self.text[wide(range.start)..wide(range.end)]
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
    /// where it has none.
    pub fn insert(&mut self, (kind, app, name): (KeyKind, &[u8], &[u8])) {
        let Err(row) = self
            .keys
            .binary_search_by(|kept| self.order(kept, (kind, app, name)))
        else {
            return;
        };
        let text_room = self.text.len() + app.len() + name.len() <= self.text_max;
        if self.keys.len() == self.keys_max || !text_room {
            self.left_out += 1;
            return;
        }
        let narrow = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        let app_start = narrow(self.text.len());
        self.text.extend_from_slice(app);
        let name_start = narrow(self.text.len());
        self.text.extend_from_slice(name);
        let end = narrow(self.text.len());
        self.keys.insert(
            row,
            UnionKey {
                kind,
                app: app_start..name_start,
                name: name_start..end,
            },
        );
        assert!(self.keys.len() <= self.keys_max);
    }

    /// Keeps the keys whose place `kept` marks and returns how many it dropped. Their names stay
    /// in the text, which the next clear empties.
    pub fn retain(&mut self, kept: &[bool]) -> u64 {
        assert_eq!(kept.len(), self.keys.len());
        let before = self.keys.len();
        let mut row = 0;
        self.keys.retain(|_| {
            row += 1;
            kept[row - 1]
        });
        u64::try_from(before - self.keys.len()).unwrap_or(u64::MAX)
    }
}
