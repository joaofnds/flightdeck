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

fn owners(cores: &[(&str, f64)]) -> Vec<BoardApp> {
    let owner = |(name, cores): &(&str, f64)| BoardApp {
        key: (KeyKind::Bundle, name.as_bytes().to_vec()),
        name: (*name).into(),
        color: None,
        cores: Some(*cores),
        memory_bytes: None,
        disk_bytes: None,
        watts: None,
        processes: None,
        pid: None,
    };
    cores.iter().map(owner).collect()
}

/// The names of `owners` as the table then lists them.
fn listed(still: &mut Still, (now, ordered): (Instant, Ordered), owners: &[BoardApp]) -> String {
    let holds = still.holds(now, ordered);
    let order = still.order(ordered.sort, owners);
    if holds {
        still.keep(order.iter().map(|&index| &owners[index].key));
    }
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
    assert_eq!(
        listed(&mut still, (start, ORDERED), &second),
        "Xcode Notes Mail"
    );

    still.pointer_moved(start);
    assert_eq!(listed(&mut still, (start, ORDERED), &first), "Mail Notes");
    let kept = listed(&mut still, (start, ORDERED), &second);
    assert_eq!(kept, "Mail Notes Xcode");

    still.pointer_left();
    assert_eq!(
        listed(&mut still, (start, ORDERED), &second),
        "Xcode Notes Mail"
    );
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
