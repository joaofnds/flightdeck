//! The lines of a chart as its key and its card list them. A stack draws far more owners on layers
//! of their own than either has room for, so each lists a few and sums the others in one row.
use super::keyed;
use crate::data::Panel;
use crate::live_board::Keyed;

/// How many owners a card lists beside the one under the pointer.
const CARD_OWNERS_MAX: usize = 8;
/// The least share of the whole an owner has a row of its own for. The owners below it would fill
/// the card of a quiet second with readings of next to nothing.
const CARD_SHARE_MIN: f32 = 0.02;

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

/// The lines of `panel` in the order its key and its data give them, but those of a stack of Apps.
pub(crate) fn lines_in_order(panel: &Panel) -> Vec<usize> {
    let lines = 0..panel.lines.len();
    // The line to read first draws last, so that it stands over the others.
    if matches!(keyed(panel), Keyed::Crossing(_)) {
        lines.rev().collect()
    } else {
        lines.collect()
    }
}

/// The rows of the card of `panel` from the top down, where each line reads `value`: the line
/// `pointed` at first. Below it a stack of owners has the whole and then the largest owners, the
/// one that reads most first, and other lines stand as they do in the chart.
pub(super) fn card_rows(
    panel: &Panel,
    pointed: Option<usize>,
    value: impl Fn(usize) -> Option<f32>,
) -> Vec<Row> {
    let lines = (0..panel.lines.len()).map(Row::of);
    let mut rows: Vec<Row> = match keyed(panel) {
        Keyed::Stacked(_) if panel.board.owners.count > 0 => {
            let listed = card_owners(panel, pointed, value);
            let whole = panel.lines.len() - 1;
            let owners = listed.iter().copied();
            let mut rows: Vec<Row> = std::iter::once(whole).chain(owners).map(Row::of).collect();
            rows.extend(beside_owners(panel, &listed));
            rows
        }
        Keyed::States => lines.collect(),
        _ => lines.rev().collect(),
    };
    rows.sort_by_key(|row| Some(row.line) != pointed);
    rows
}

/// The owners the card of the stack `panel` lists, the one that reads most first: the largest of
/// those with a share of the whole worth a row, and the one `pointed` at.
fn card_owners(
    panel: &Panel,
    pointed: Option<usize>,
    value: impl Fn(usize) -> Option<f32>,
) -> Vec<usize> {
    let whole = panel.lines.len().checked_sub(1).and_then(&value);
    let least = whole.unwrap_or(0.0) * CARD_SHARE_MIN;
    let read = (0..panel.board.owners.count).filter_map(|line| Some((line, value(line)?)));
    let mut read: Vec<(usize, f32)> = read
        .filter(|(line, value)| *value > 0.0 && *value >= least && Some(*line) != pointed)
        .collect();
    read.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    let largest = read.into_iter().take(CARD_OWNERS_MAX).map(|(line, _)| line);
    let pointed = pointed.filter(|line| *line < panel.board.owners.count);
    largest.chain(pointed).collect()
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
