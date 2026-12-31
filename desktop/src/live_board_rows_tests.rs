use serde_json::json;

use super::{Row, card_rows, key_rows, lines_in_order};
use crate::charts::board::OwnerLayers;
use crate::charts::content::tests::panel_of;
use crate::data::Panel;

/// A stack of `owners`, the others, the rest of the Mac and the whole, whose key names `named`.
fn stack(owners: usize, named: &[usize]) -> Panel {
    let owned = (0..owners).map(|owner| owner.to_string());
    let beside = ["others", "rest", "whole"].map(str::to_owned);
    let lines = owned.chain(beside).map(|name| {
        let stacked = name != "whole";
        json!({"name": name, "color": "#4080c0", "values": [1.0], "stack": stacked})
    });
    let mut panel = panel_of(&json!({
        "id": "cpu", "title": "CPU", "unit": "", "stack": true,
        "lines": lines.collect::<Vec<_>>(),
    }));
    panel.board.owners = OwnerLayers {
        count: owners,
        named: named.to_vec(),
    };
    panel
}

fn row(line: usize, with: &[usize]) -> Row {
    Row {
        line,
        with: with.to_vec(),
    }
}

#[test]
fn a_key_names_a_few_owners_and_sums_the_rest() {
    // Goal: the readings of a key add up to the heading's, however few owners it names.
    // Method: name two of four, in an order of their own.
    let panel = stack(4, &[2, 0]);

    let rows = key_rows(&panel);

    assert_eq!(
        rows,
        [row(2, &[]), row(0, &[]), row(4, &[1, 3]), row(5, &[])]
    );
    let read = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0].map(Some);
    let read = rows.iter().map(|row| row.reading(|line| read[line]));
    let read: Vec<_> = read.collect();
    assert_eq!(read, [Some(4.0), Some(1.0), Some(26.0), Some(32.0)]);
}

#[test]
fn a_sum_over_a_missed_tick_is_no_reading() {
    // Goal: a missing reading never looks like a zero. Method: read nothing on any line.
    let rows = key_rows(&stack(2, &[0]));

    assert!(rows.iter().all(|row| row.reading(|_| None).is_none()));
}

#[test]
fn a_card_lists_the_largest_owners_first() {
    // Goal: pointing at a graph of dozens of Apps says who used most then, in a list that fits.
    // Method: read eleven owners, one of them nothing, and point at the least of the others.
    let panel = stack(11, &[]);
    let read = [
        5.0, 1.0, 9.0, 0.0, 8.0, 7.0, 6.0, 4.0, 3.0, 2.0, 2.5, 0.0, 0.0, 47.5,
    ];
    let value = |line: usize| Some(read[line]);
    let rows = |pointed| card_rows(&panel, pointed, value);
    let lines = |rows: &[Row]| -> Vec<usize> { rows.iter().map(|row| row.line).collect() };

    let largest = rows(None);
    assert_eq!(lines(&largest), [13, 2, 4, 5, 6, 0, 7, 8, 10, 11, 12]);
    assert_eq!(largest[9].with, [1, 3, 9]);

    let pointed = rows(Some(1));
    assert_eq!(lines(&pointed), [1, 13, 2, 4, 5, 6, 0, 7, 8, 10, 11, 12]);
    assert_eq!(pointed[10].with, [3, 9]);
}

#[test]
fn a_card_sums_the_owners_that_did_next_to_nothing() {
    // Goal: a quiet second does not fill the card with rows of nothing. Method: have one owner read
    // nearly all of the whole, and one each side of the least share that has a row.
    let panel = stack(3, &[]);
    let read = [9.6, 0.21, 0.19, 0.0, 0.0, 10.0];

    let rows = card_rows(&panel, None, |line| Some(read[line]));

    assert_eq!(
        rows,
        [
            row(5, &[]),
            row(0, &[]),
            row(1, &[]),
            row(3, &[2]),
            row(4, &[])
        ]
    );
}

/// A chart of `names`, one layer on another where it `stacks`.
fn lines(names: &[&str], stacks: bool) -> Panel {
    let lines = names
        .iter()
        .map(|name| json!({"name": name, "color": "#4080c0", "values": [1.0]}));
    panel_of(&json!({
        "id": "load", "title": "Load average", "unit": "", "stack": stacks,
        "lines": lines.collect::<Vec<_>>(),
    }))
}

#[test]
fn lines_that_cross_read_from_the_one_drawn_last() {
    // Goal: a graph's key and its data name first the line that stands over the others.
    // Method: order three lines the chart draws from the longest mean to the shortest.
    let panel = lines(&["15 min", "5 min", "1 min"], false);

    assert_eq!(lines_in_order(&panel), [2, 1, 0]);
}

#[test]
fn layers_read_as_the_chart_draws_them() {
    // Goal: the parts of a whole keep the order the file of dashboards gives them.
    // Method: order two layers.
    let panel = lines(&["Apps", "Locked"], true);

    assert_eq!(lines_in_order(&panel), [0, 1]);
}
