use super::{DrawnReading, DrawnReadings};
use crate::read::Evidence;
use crate::summary::{AppSummary, Name, Named, Reading};

/// A summary of each way a point can lack some of what its owner read: `lacks` has a bit for
/// each.
fn summary(lacks: u64) -> AppSummary {
    let has = |bit: u32| lacks.strict_shr(bit) & 1;
    let known = has(0) == 0;
    let reading = Reading {
        value: 7,
        elapsed: 1,
    };
    let name = Name {
        offset: 0,
        run: 0,
        part: 0,
        tick: 0,
    };
    AppSummary {
        sum: if known { 7 } else { 0 },
        evidence: Evidence {
            measured: if known { 3 } else { 0 },
            missing: 2 * has(1),
            refused: 5 * has(2),
            dropped: 11 * has(3),
        },
        withheld: 13 * has(4),
        partial: 0,
        high: known.then_some(Named { reading, name }),
    }
}

/// What a chart takes from `reading`: its sum, the time withheld, the counts and whether any
/// member had a value.
fn told(reading: &DrawnReading) -> (i64, u64, Evidence, bool) {
    let DrawnReading {
        sum,
        withheld,
        counts,
        known,
    } = *reading;
    (sum, withheld, counts.evidence(), known)
}

#[test]
fn a_reading_keeps_all_that_was_lost_of_it_whichever_file_lost_it() {
    // Goal: a point several files give never says an App used nothing, or less, in time nobody
    // could read it. Method: add every pair of summaries, each whole or lacking any of what can be
    // lost, to one owner of two, and compare with the sums of the two taken apart.
    for (first, second) in (0..32).flat_map(|first| (0..32).map(move |second| (first, second))) {
        let (one, other) = (summary(first), summary(second));
        let mut readings = rows(1);

        readings.add(0, 1, &one).unwrap();
        readings.add(0, 1, &other).unwrap();

        let row: Vec<_> = readings.row(0).map(|reading| told(&reading)).collect();
        assert_eq!(row, [together(&one, &other)], "{first:b} then {second:b}");
        assert!(readings.reading(0, 0).is_none());
    }
}

#[test]
fn each_app_keeps_its_own_losses_at_each_point() {
    // Goal: no App is said to have lost what another lost, or what it lost itself at another time.
    // Method: give two owners over three points a summary each that lacks something else, then all
    // of them a second one, and read each back.
    let places = (0..3).flat_map(|row| [(row, 0), (row, 1)]);
    let first = [0b00001, 0, 0b00010, 0b00100, 0b01000, 0b10000];
    let second = [0, 0b00010, 0b00100, 0b01000, 0b10000, 0b00001];
    let mut readings = rows(3);

    for lacks in [first, second] {
        for ((row, owner), lacks) in places.clone().zip(lacks) {
            readings.add(row, owner, &summary(lacks)).unwrap();
        }
    }

    for (index, (row, owner)) in places.enumerate() {
        let (one, other) = (summary(first[index]), summary(second[index]));
        let reading = readings.reading(row, owner).unwrap();
        assert_eq!(told(&reading), together(&one, &other), "{row} {owner}");
    }
}

/// Room for what two owners read in `count` points.
fn rows(count: usize) -> DrawnReadings {
    let mut readings = DrawnReadings {
        count: 2,
        cells: Vec::new(),
        parts: Vec::new(),
    };
    for row in 0..count {
        readings.row_add(row);
    }
    readings
}

/// What a chart takes from `one` and `other` of one owner in one point.
fn together(one: &AppSummary, other: &AppSummary) -> (i64, u64, Evidence, bool) {
    let mut evidence = one.evidence;
    evidence.merge(&other.evidence).unwrap();
    let known = one.high.is_some() || other.high.is_some();
    (
        one.sum + other.sum,
        one.withheld + other.withheld,
        evidence,
        known,
    )
}
