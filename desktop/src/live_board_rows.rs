//! The lines of a chart as its key and its card list them. A stack draws far more owners on layers
//! of their own than either has room for, so each lists a few and sums the others in one row.
use super::keyed;
use crate::data::Panel;
use crate::live_board::Keyed;

/// How many owners a card lists beside the one under the pointer.
const CARD_OWNERS_MAX: usize = 8;

/// One row: a line of a chart, or several as one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    /// The line it is named and colored after.
    pub(super) line: usize,
    /// The lines whose readings it adds to that one's.
    pub(super) with: Vec<usize>,
}

impl Row {
    pub(super) fn of(line: usize) -> Self {
        Self {
            line,
            with: Vec::new(),
        }
    }

    /// Whether it is of several lines, each in a color of its own.
    pub(super) fn sums(&self) -> bool {
        !self.with.is_empty()
    }

    /// What the row reads where each of its lines reads `value`, none where the chart was not read.
    pub(super) fn reading(&self, value: impl Fn(usize) -> Option<f32>) -> Option<f32> {
        let own = value(self.line)?;
        let with = self.with.iter().filter_map(|&line| value(line));
        Some(own + with.sum::<f32>())
    }
}

/// The rows of the key of the stack `panel`, in its order: the owners it names, everyone else, and
/// what no owner accounts for. The heading reads the whole they add up to.
pub(super) fn key_rows(panel: &Panel) -> Vec<Row> {
    let layers = &panel.board.owners;
    let mut rows: Vec<Row> = layers.named.iter().copied().map(Row::of).collect();
    rows.extend(beside_owners(panel, &layers.named));
    rows
}

/// The rows of the card of `panel` from the top down, where each line reads `value`: the line
/// `pointed` at, and then the others as they stand on each other, the whole over its layers. Of the
/// owners of a stack it lists the largest.
pub(super) fn card_rows(
    panel: &Panel,
    pointed: Option<usize>,
    value: impl Fn(usize) -> Option<f32>,
) -> Vec<Row> {
    let last = panel.lines.len().saturating_sub(1);
    let mut rows = if matches!(keyed(panel), Keyed::Stacked(_)) {
        let listed = card_owners(panel, pointed, value);
        let mut rows: Vec<Row> = listed.iter().copied().map(Row::of).collect();
        rows.extend(beside_owners(panel, &listed));
        rows.push(Row::of(last));
        rows
    } else {
        (0..panel.lines.len()).map(Row::of).collect()
    };
    if !matches!(keyed(panel), Keyed::States) {
        rows.reverse();
    }
    rows.sort_by_key(|row| Some(row.line) != pointed);
    rows
}

/// The owners the card of the stack `panel` lists, from the lowest layer up: the largest of those
/// that read anything, and the one `pointed` at.
fn card_owners(
    panel: &Panel,
    pointed: Option<usize>,
    value: impl Fn(usize) -> Option<f32>,
) -> Vec<usize> {
    let read = (0..panel.board.owners.count).filter_map(|line| Some((line, value(line)?)));
    let mut read: Vec<(usize, f32)> = read
        .filter(|(line, value)| *value > 0.0 && Some(*line) != pointed)
        .collect();
    read.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    let largest = read.into_iter().take(CARD_OWNERS_MAX).map(|(line, _)| line);
    let pointed = pointed.filter(|line| *line < panel.board.owners.count);
    let mut listed: Vec<usize> = largest.chain(pointed).collect();
    listed.sort_unstable();
    listed
}

/// The rows of the stack `panel` over its owners' own: every owner but those `listed`, and what no
/// owner accounts for.
fn beside_owners(panel: &Panel, listed: &[usize]) -> Vec<Row> {
    let owners = panel.board.owners.count;
    let whole = panel.lines.len().saturating_sub(1);
    let mut rows: Vec<Row> = (owners..whole).map(Row::of).collect();
    if let Some(others) = rows.first_mut() {
        others.with = (0..owners).filter(|line| !listed.contains(line)).collect();
    }
    rows
}

#[cfg(test)]
#[path = "live_board_rows_tests.rs"]
mod tests;
