//! What keeps the rows of a table from changing places more than they have to. Their readings go
//! on, but a row that moved from under the pointer would have the press meant for it land on
//! another one.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long the pointer rests before the rows go back in order. No one aims for as long, and a Mac
/// left alone with the pointer on a table keeps what uses the most on top.
pub(crate) const REST_MAX: Duration = Duration::from_secs(10);

/// The rows of a table, each known by its `Key`, and what they are ordered by, which puts every row
/// in a new place once it changes.
pub(crate) struct Still<Ordered, Key> {
    /// When the pointer last moved among the rows or its wheel scrolled them, none while it is
    /// elsewhere.
    moved: Option<Instant>,
    /// Whether every row keeps its place, whatever it reads by now.
    holds: bool,
    ordered: Option<Ordered>,
    /// Where the table lists each row.
    places: BTreeMap<Key, usize>,
}

impl<Ordered, Key> Default for Still<Ordered, Key> {
    fn default() -> Self {
        Self {
            moved: None,
            holds: false,
            ordered: None,
            places: BTreeMap::new(),
        }
    }
}

impl<Ordered: PartialEq, Key: Clone + Ord> Still<Ordered, Key> {
    pub(crate) fn pointer_moved(&mut self, now: Instant) {
        self.moved = Some(now);
    }

    pub(crate) fn pointer_left(&mut self) {
        self.moved = None;
    }

    /// Settles whether the pointer is in use among the rows at `now`, which keeps each where it is,
    /// and lets go of the places they had in another order.
    pub(crate) fn settle(&mut self, now: Instant, ordered: Ordered) {
        let moved = self.moved;
        self.holds = moved.is_some_and(|moved| now.saturating_duration_since(moved) < REST_MAX);
        if self.ordered.as_ref() != Some(&ordered) {
            self.places.clear();
        }
        self.ordered = Some(ordered);
    }

    /// Puts `rows`, which come in the order of their readings, in the order the table lists them.
    /// Those that say the same stay in the order they had, so that a row moves only to pass
    /// another. In the order of their readings, or of their names, most rows would move for a
    /// change no one can read.
    pub(crate) fn arrange<'a>(
        &self,
        rows: &mut [usize],
        says: impl Fn(usize) -> String,
        key: impl Fn(usize) -> &'a Key,
    ) where
        Key: 'a,
    {
        // Finding a place compares names, so each row's is found once and not at every comparison.
        let place = |&row: &usize| self.places.get(key(row)).copied().unwrap_or(usize::MAX);
        if self.holds {
            rows.sort_by_cached_key(place);
            return;
        }
        let mut said: Vec<_> = rows.iter().map(|&row| (says(row), row)).collect();
        for alike in said.chunk_by_mut(|(left, _), (right, _)| left == right) {
            alike.sort_by_cached_key(|(_, row)| place(row));
        }
        for (row, (_, said)) in rows.iter_mut().zip(said) {
            *row = said;
        }
    }

    /// Takes the places of `rows` from the order the table lists them in. While they are held, one
    /// that comes stands after those there, and one that went finds its place again.
    pub(crate) fn keep<'a>(&mut self, rows: impl IntoIterator<Item = &'a Key>)
    where
        Key: 'a,
    {
        if !self.holds {
            self.places.clear();
        }
        for row in rows {
            let place = self.places.len();
            if !self.places.contains_key(row) {
                self.places.insert(row.clone(), place);
            }
        }
    }
}
