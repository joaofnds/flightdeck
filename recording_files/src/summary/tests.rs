use super::{AppSecond, AppSummary, Name, Named, Reading, SeriesSummary};
use crate::machine::Kind;

fn name(offset: u32, run: u32) -> Name {
    Name {
        offset,
        run,
        part: 0,
        tick: u64::from(offset),
    }
}

fn named(value: i64, elapsed: u64, offset: u32, run: u32) -> Named {
    Named {
        reading: Reading { value, elapsed },
        name: name(offset, run),
    }
}

#[test]
fn a_rate_s_highest_is_the_largest_change_over_its_elapsed_time() {
    // Goal: a counter's highest is the second of the highest rate, not of the largest change.
    // Method: add 100 over two seconds and 60 over one second.
    let mut summary = SeriesSummary::default();

    summary.add(Kind::Counter, named(100, 2_000, 3, 0));
    summary.add(Kind::Counter, named(60, 1_000, 4, 0));

    assert_eq!(summary.high, Some(named(60, 1_000, 4, 0)));
    assert_eq!(summary.first, Some(named(100, 2_000, 3, 0)));
}

#[test]
fn equal_highs_keep_the_earliest() {
    // Goal: where two readings tie, the highest names the earliest, so every merge keeps the
    // same one.
    // Method: add equal readings latest first.
    let mut summary = SeriesSummary::default();

    summary.add(Kind::Gauge, named(5, 1, 9, 0));
    summary.add(Kind::Gauge, named(5, 1, 2, 1));

    assert_eq!(summary.high, Some(named(5, 1, 2, 1)));
}

#[test]
fn a_counter_without_elapsed_time_is_neither_first_nor_highest() {
    // Goal: a run's first tick, which has no rate, never stands as a series' first or highest.
    // Method: add a reading of no elapsed time and then a small one.
    let mut summary = SeriesSummary::default();

    summary.add(Kind::Counter, named(1_000_000, 0, 0, 0));
    summary.add(Kind::Counter, named(1, 1_000, 1, 0));

    assert_eq!(summary.first, Some(named(1, 1_000, 1, 0)));
    assert_eq!(summary.high, Some(named(1, 1_000, 1, 0)));
}

#[test]
fn two_runs_merge_to_the_same_summary_in_either_order() {
    // Goal: summaries across runs merge exactly, whichever file a merge meets first.
    // Method: merge two runs' App summaries both ways and compare.
    let mut first = AppSummary::default();
    let mut second = AppSummary::default();
    let seconds = [(3, 10), (0, 0), (7, 30)];
    for (offset, &(known_sum, known)) in seconds.iter().enumerate() {
        let one = AppSecond {
            known_sum,
            known,
            unknown: 0,
        };
        first
            .add(
                Kind::Counter,
                one,
                Some(1_000),
                name(u32::try_from(offset).unwrap(), 0),
            )
            .unwrap();
        second
            .add(
                Kind::Counter,
                one,
                Some(500),
                name(u32::try_from(offset).unwrap(), 1),
            )
            .unwrap();
    }

    let mut forward = first;
    forward.merge(Kind::Counter, &second).unwrap();
    let mut backward = second;
    backward.merge(Kind::Counter, &first).unwrap();

    assert_eq!(forward, backward);
    assert_eq!(forward.sum, 20);
    assert_eq!(forward.high, Some(named(7, 500, 2, 1)));
}

#[test]
fn a_second_whose_members_are_all_withheld_counts_as_withheld_time() {
    // Goal: an App's mean leaves out the seconds none of its members' changes are known in,
    // rather than counting them as zero.
    // Method: add a second of two withheld members and one of a known member.
    let mut summary = AppSummary::default();
    let withheld = AppSecond {
        known_sum: 0,
        known: 0,
        unknown: 2,
    };
    let read = AppSecond {
        known_sum: 50,
        known: 1,
        unknown: 0,
    };

    summary
        .add(Kind::Counter, withheld, Some(1_000), name(0, 0))
        .unwrap();
    summary
        .add(Kind::Counter, read, Some(1_000), name(1, 0))
        .unwrap();

    assert_eq!(
        (summary.sum, summary.withheld, summary.partial),
        (50, 1_000, 2)
    );
}

macro_rules! not_finite_cases {
    ($($name:ident: $value:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a float that is not a number or is infinite never stands as a series'
                // first or highest, since every reader refuses a summary that holds one.
                // Method: add the float and then 1.5.
                let mut summary = SeriesSummary::default();
                let bits = |value: f64| value.to_bits().cast_signed();

                summary.add(Kind::Float, named(bits($value), 1, 3, 0));
                summary.add(Kind::Float, named(bits(1.5), 1, 4, 0));

                assert_eq!(summary.first, Some(named(bits(1.5), 1, 4, 0)));
                assert_eq!(summary.high, Some(named(bits(1.5), 1, 4, 0)));
            }
        )*
    };
}

not_finite_cases! {
    a_float_that_is_not_a_number_is_neither_first_nor_highest: f64::NAN;
    an_infinite_float_is_neither_first_nor_highest: f64::INFINITY;
    a_negative_infinite_float_is_neither_first_nor_highest: f64::NEG_INFINITY;
}
