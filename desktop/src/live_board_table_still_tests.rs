//! Goal: a press lands on the row the user aimed at, and a table no one aims at is in order.
//! Method: have two Apps trade places, and one more come, with the pointer moving among the rows,
//! resting, gone, and with another order asked for.
use std::time::Instant;

use recording_files::apps::KeyKind;

use super::*;
use crate::live_board::Column;
use crate::live_still::REST_MAX;

const ORDERED: Ordered = Ordered {
    list: TableList::Apps,
    sort: Sort {
        column: Column::Processor,
        reversed: false,
    },
    range: Range::Last(60),
    second: None,
};

fn owners(used: &[(&str, f64)]) -> Vec<BoardApp> {
    let owner = |(name, percent): &(&str, f64)| BoardApp {
        key: (KeyKind::Bundle, name.as_bytes().to_vec()),
        name: (*name).into(),
        color: None,
        processor_percent: Some(*percent),
        memory_bytes: None,
        disk_bytes: None,
        network_bytes: None,
        watts: None,
        processes: None,
        pid: None,
    };
    used.iter().map(owner).collect()
}

/// The names of `owners` as the table then lists them.
fn listed(still: &mut Still, (now, ordered): (Instant, Ordered), owners: &[BoardApp]) -> String {
    still.settle(now, ordered);
    let order = still.order(ordered.sort, owners);
    still.keep(order.iter().map(|&index| &owners[index].key));
    let names = order.iter().map(|&index| &*owners[index].name);
    names.collect::<Vec<_>>().join(" ")
}

#[test]
fn rows_stay_under_a_pointer_that_moves_and_new_ones_follow_them() {
    let start = Instant::now();
    let [first, second] = [
        owners(&[("Mail", 2.0), ("Notes", 1.0)]),
        owners(&[("Mail", 1.0), ("Notes", 2.0), ("Xcode", 9.0)]),
    ];
    let mut still = Still::default();
    assert_eq!(listed(&mut still, (start, ORDERED), &first), "Mail Notes");

    still.pointer_moved(start);
    let kept = listed(&mut still, (start, ORDERED), &second);
    assert_eq!(kept, "Mail Notes Xcode");

    still.pointer_left();
    assert_eq!(
        listed(&mut still, (start, ORDERED), &second),
        "Xcode Notes Mail"
    );
}

#[test]
fn rows_that_read_alike_stay_in_the_order_they_had() {
    // Goal: with the pointer elsewhere, a row moves only once it reads more than the one over it.
    // Method: have two Apps trade places by a thousandth of a core, which the table does not say,
    // and then by one it says.
    let start = Instant::now();
    let mut still = Still::default();
    let first = owners(&[("Mail", 0.021), ("Notes", 0.02)]);
    assert_eq!(listed(&mut still, (start, ORDERED), &first), "Mail Notes");

    let alike = owners(&[("Mail", 0.02), ("Notes", 0.021)]);
    assert_eq!(listed(&mut still, (start, ORDERED), &alike), "Mail Notes");
    let apart = owners(&[("Mail", 0.02), ("Notes", 0.03)]);
    assert_eq!(listed(&mut still, (start, ORDERED), &apart), "Notes Mail");
}

#[test]
fn rows_go_back_in_order_once_the_pointer_rested_or_another_order_was_asked_for() {
    let start = Instant::now();
    let [first, second] = [
        owners(&[("Mail", 2.0), ("Notes", 1.0)]),
        owners(&[("Mail", 1.0), ("Notes", 2.0)]),
    ];
    let next = Ordered {
        range: Range::Last(300),
        ..ORDERED
    };

    for asked in [(start + REST_MAX, ORDERED), (start, next)] {
        let mut still = Still::default();
        still.pointer_moved(start);
        assert_eq!(listed(&mut still, (start, ORDERED), &first), "Mail Notes");
        assert_eq!(listed(&mut still, asked, &second), "Notes Mail");
    }
}
