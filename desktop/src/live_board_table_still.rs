//! The order the table of Apps lists its rows in, which moves each no more than it has to.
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
    /// table keeps together are no owner, so they end the list.
    pub(crate) fn order(&self, sort: Sort, owners: &[BoardApp]) -> Vec<usize> {
        let mut order = sort.order(owners);
        let says = |owner: usize| sort.column.says(&owners[owner]);
        self.arrange(&mut order, says, |owner| &owners[owner].key);
        order.sort_by_key(|&owner| owners[owner].key.0 == KeyKind::Ungrouped);
        order
    }
}

#[cfg(test)]
#[path = "live_board_table_still_tests.rs"]
mod tests;
