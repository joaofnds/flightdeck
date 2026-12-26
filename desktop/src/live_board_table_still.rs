//! The places the table of Apps keeps for its rows while the pointer is among them.
use recording_files::apps::KeyKind;

use crate::live_board::Sort;
use crate::live_projection::{AppKeyed, BoardApp, TableList};
use crate::time_range::Range;

/// What the rows are ordered by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ordered {
    pub(crate) list: TableList,
    pub(crate) sort: Sort,
    pub(crate) range: Range,
    /// The second they read, none while they read the means over the range.
    pub(crate) second: Option<u64>,
}

pub(crate) type Still = crate::live_still::Still<Ordered, AppKeyed>;

impl Still {
    /// The places of `owners` in the order of `sort`, but those kept where they were. Those the
    /// table keeps together are no owner, so they rank with none and end the list.
    pub(crate) fn order(&self, sort: Sort, owners: &[BoardApp]) -> Vec<usize> {
        let mut order = sort.order(owners);
        order.sort_by_key(|&index| {
            let key = &owners[index].key;
            (key.0 == KeyKind::Ungrouped, self.place(key))
        });
        order
    }
}

#[cfg(test)]
#[path = "live_board_table_still_tests.rs"]
mod tests;
