use super::{AppSecond, AppSummary, Name, Named, Reading, SeriesSummary, Summarized};
use crate::bounds::MACHINE_SERIES_MAX;
use crate::convert::usize_from_u32;
use crate::lines::{LINE_INSTANCES_MAX, Line};
use crate::machine::{CPUS_MAX, FANS_MAX, Kind, code, machine_reading};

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

#[test]
fn a_line_has_the_instances_its_line_names_and_a_reading_those_below_its_count() {
    // Goal: a whole-Mac summary column of a line or of a reading is read with its kind and
    // checked against the instances it has.
    // Method: the shape and the instances at each edge of a line of each fan, of a line of each
    // performance level, of a line of one series and of the user ticks of each CPU.
    let fans = Summarized::Line(Line::FanSpeed(0).code());
    let levels = Summarized::Line(Line::CpuLevelBusy(crate::lines::CpuLevel::Fastest).code());
    let busy = Summarized::Line(Line::CpuBusy.code());
    let user = Summarized::Reading(code("cpu_user_ticks"));

    let lines_max = usize_from_u32(LINE_INSTANCES_MAX);
    let user_kind = machine_reading(code("cpu_user_ticks")).unwrap().kind;
    assert_eq!(fans.shape(), Some((Kind::Float, lines_max)));
    assert_eq!(busy.shape(), Some((Kind::Float, lines_max)));
    assert_eq!(
        user.shape(),
        Some((user_kind, usize_from_u32(CPUS_MAX).min(MACHINE_SERIES_MAX)))
    );
    assert_eq!([fans.has(FANS_MAX - 1), fans.has(FANS_MAX)], [true, false]);
    assert_eq!([levels.has(1), levels.has(2)], [true, false]);
    assert_eq!([busy.has(0), busy.has(1)], [true, false]);
    assert_eq!([user.has(CPUS_MAX - 1), user.has(CPUS_MAX)], [true, false]);
}

#[test]
fn a_code_this_build_does_not_know_has_no_shape_and_no_instance() {
    // Goal: a column of a reading or a line this build does not know is not read.
    // Method: the shape and instance 0 of an unknown reading code and an unknown line code.
    let unknown = [Summarized::Reading(u16::MAX), Summarized::Line(u16::MAX)];

    let shapes = unknown.map(Summarized::shape);
    let instances = unknown.map(|summarized| summarized.has(0));

    assert_eq!(shapes, [None, None]);
    assert_eq!(instances, [false, false]);
}

#[test]
fn every_reading_orders_before_every_line() {
    // Goal: the whole-Mac summaries sort as their columns' ids do, each reading's before each
    // line's.
    // Method: compare the reading of the largest code with the line of the smallest.
    let ordered = Summarized::Reading(u16::MAX) < Summarized::Line(0);

    assert!(ordered);
}
