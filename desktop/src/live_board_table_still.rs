//! The places the table's rows keep while the pointer is among them. Their readings go on, but a
//! row that moved from under the pointer would have the press meant for it land on another App.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use recording_files::apps::KeyKind;

use crate::live_board::Sort;
use crate::live_projection::{AppKeyed, BoardApp, TableList};
use crate::time_range::Range;

/// How long the pointer rests before the rows go back in order. No one aims for as long, and a Mac
/// left alone with the pointer on the table keeps what uses the most on top.
const REST_MAX: Duration = Duration::from_secs(10);

/// What the rows are ordered by, which puts every row in a new place once it changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ordered {
    pub(crate) list: TableList,
    pub(crate) sort: Sort,
    pub(crate) range: Range,
    /// The second they read, none while they read the means over the range.
    pub(crate) second: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Still {
    /// When the pointer last moved among the rows, none while it is elsewhere.
    moved: Option<Instant>,
    ordered: Option<Ordered>,
    places: BTreeMap<AppKeyed, usize>,
}

impl Still {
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
        if !aims || self.ordered != Some(ordered) {
            self.places.clear();
        }
        self.ordered = Some(ordered);
        aims
    }

    /// Keeps each of `owners` where the table lists it, one the table had not listed after those it
    /// had.
    pub(crate) fn keep<'a>(&mut self, owners: impl IntoIterator<Item = &'a BoardApp>) {
        for owner in owners {
            let place = self.places.len();
            if !self.places.contains_key(&owner.key) {
                self.places.insert(owner.key.clone(), place);
            }
        }
    }

    /// The places of `owners` in the order of `sort`, but those kept where they were. Those the
    /// table keeps together are no owner, so they rank with none and end the list.
    pub(crate) fn order(&self, sort: Sort, owners: &[BoardApp]) -> Vec<usize> {
        let mut order = sort.order(owners);
        order.sort_by_key(|&index| {
            let owner = &owners[index];
            let kept = self.places.get(&owner.key);
            (
                owner.key.0 == KeyKind::Ungrouped,
                kept.copied().unwrap_or(usize::MAX),
            )
        });
        order
    }
}

#[cfg(test)]
#[path = "live_board_table_still_tests.rs"]
mod tests;
