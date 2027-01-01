use std::cell::Cell;

use super::{LOOKS_MAX, ReadError, renewal_seen};

/// The most clock ticks between the two looks a renewal comes between, in these tests.
const APART_MAX: u64 = 4;

/// What a watch gives of an SMC that shows each of `looks`, a clock and the power then, in turn.
fn seen_in(looks: &[(u64, f32)]) -> Option<u64> {
    let index = Cell::new(0);
    renewal_seen(
        || Ok(looks[index.get()].1),
        || {
            index.set(index.get() + 1);
            true
        },
        || looks[index.get()].0,
        APART_MAX,
    )
    .unwrap()
}

#[test]
fn a_renewal_is_the_first_look_that_shows_another_power() {
    // Goal: the watch gives the moment the SMC's power changed, never a later renewal's.
    // Method: show 60 W at two looks and another power at each of the two after them.
    let seen = seen_in(&[(10, 60.0), (14, 60.0), (18, 70.0), (22, 80.0)]);

    assert_eq!(Some(18), seen);
}

#[test]
fn a_renewal_seen_long_after_the_look_before_is_passed_over() {
    // Goal: a watch that stood still, as on a busy Mac or one that slept, never takes the moment
    // it went on for the renewal's.
    // Method: show another power 5 clock ticks after a look, one past the most, and the next
    // renewal within 4.
    let seen = seen_in(&[(10, 60.0), (15, 70.0), (19, 70.0), (23, 80.0)]);

    assert_eq!(Some(23), seen);
}

#[test]
fn a_power_that_never_changes_ends_the_watch() {
    // Goal: an SMC that renews nothing costs one watch of a bounded length.
    // Method: show the same power at every look, and count the rests between them.
    let mut rests = 0;

    let seen = renewal_seen(
        || Ok(60.0),
        || {
            rests += 1;
            true
        },
        || 1,
        APART_MAX,
    );

    assert_eq!(Ok(None), seen);
    assert_eq!(LOOKS_MAX, rests);
}

#[test]
fn the_end_of_the_run_ends_the_watch() {
    // Goal: a recorder told to stop never waits out the seconds a watch may take.
    // Method: end the run at the first rest, before a look that would show a renewal.
    let mut looks = [60.0, 70.0].into_iter();

    let seen = renewal_seen(|| Ok(looks.next().unwrap()), || false, || 1, APART_MAX);

    assert_eq!(Ok(None), seen);
}

#[test]
fn a_failed_look_ends_the_watch_with_its_error() {
    // Goal: an SMC that stops answering is reported, never taken for one that renews nothing.
    // Method: fail the first look, and in another watch the second.
    let failure = ReadError::Native(-71);

    let seen = [vec![Err(failure)], vec![Ok(60.0), Err(failure)]].map(|looks| {
        let mut looks = looks.into_iter();
        renewal_seen(|| looks.next().unwrap(), || true, || 1, APART_MAX)
    });

    assert_eq!([Err(failure); 2], seen);
}
