//! Goal: a glance tells a core at rest from a core nobody read.
//! Method: each test gives the bars of a few cores and compares how tall they stand.
use super::*;

#[test]
fn a_core_stands_as_tall_as_it_was_busy() {
    assert_eq!(
        heights(&[Some(0.5), Some(1.0)], 2, 18.0),
        [Some(9.0), Some(18.0)]
    );
}

#[test]
fn a_core_at_rest_has_a_foot() {
    assert_eq!(heights(&[Some(0.0)], 1, 18.0), [Some(1.0)]);
}

#[test]
fn a_core_nobody_read_has_no_bar() {
    assert_eq!(
        heights(&[None, Some(0.5)], 3, 18.0),
        [None, Some(9.0), None]
    );
}

#[test]
fn a_change_of_less_than_half_a_point_is_none() {
    assert_eq!(
        heights(&[Some(0.51)], 1, 18.0),
        heights(&[Some(0.5)], 1, 18.0)
    );
}
