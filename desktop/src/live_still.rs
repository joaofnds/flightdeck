//! The places rows keep while the pointer is among them. Their readings go on, but a row that moved
//! from under the pointer would have the press meant for it land on another one.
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
    ordered: Option<Ordered>,
    places: BTreeMap<Key, usize>,
}

impl<Ordered, Key> Default for Still<Ordered, Key> {
    fn default() -> Self {
        Self {
            moved: None,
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

    /// Whether the rows keep the places they have at `now`, once those of another order are let
    /// go.
    pub(crate) fn holds(&mut self, now: Instant, ordered: Ordered) -> bool {
        let moved = self.moved;
        let aims = moved.is_some_and(|moved| now.saturating_duration_since(moved) < REST_MAX);
        if !aims || self.ordered.as_ref() != Some(&ordered) {
            self.places.clear();
        }
        self.ordered = Some(ordered);
        aims
    }

    /// Keeps each of `rows` where the table lists it, one the table had not listed after those it
    /// had.
    pub(crate) fn keep<'a>(&mut self, rows: impl IntoIterator<Item = &'a Key>)
    where
        Key: 'a,
    {
        for row in rows {
            let place = self.places.len();
            if !self.places.contains_key(row) {
                self.places.insert(row.clone(), place);
            }
        }
    }

    /// Where `row` is kept, past every other for one that is not.
    pub(crate) fn place(&self, row: &Key) -> usize {
        self.places.get(row).copied().unwrap_or(usize::MAX)
    }
}
