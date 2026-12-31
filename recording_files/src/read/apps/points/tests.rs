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
        let mut readings = DrawnReadings {
            count: 2,
            cells: Vec::new(),
            parts: Vec::new(),
        };
        readings.row_add(0);

        readings.add(0, 1, &one).unwrap();
        readings.add(0, 1, &other).unwrap();

        let mut evidence = one.evidence;
        evidence.merge(&other.evidence).unwrap();
        let expected = (
            one.sum + other.sum,
            one.withheld + other.withheld,
            evidence,
            one.high.is_some() || other.high.is_some(),
        );
        let row: Vec<_> = readings.row(0).map(|reading| told(&reading)).collect();
        assert_eq!(row, [expected], "{first:b} then {second:b}");
        assert!(readings.reading(0, 0).is_none());
    }
}
