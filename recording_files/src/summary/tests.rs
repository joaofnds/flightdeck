use super::{AppSecond, AppSummary, High, LineForm, LineSummary, Name, Named, Reading};
use crate::Refusal;
use crate::machine::Kind;
use crate::varint::{Cursor, Writer};

fn name(offset: u32, run: u32) -> Name {
    Name {
        offset,
        run,
        part: 0,
        tick: u64::from(offset),
    }
}

/// A second of an App whose one member's value is `known_sum`.
fn second_of(known_sum: i64) -> AppSecond {
    AppSecond {
        known_sum,
        known: 1,
        unknown: 0,
    }
}

#[test]
fn a_rate_s_highest_is_the_largest_change_over_its_elapsed_time() {
    // Goal: a counter's highest is the second of the highest rate, not of the largest change.
    // Method: add 100 over two seconds and 60 over one second.
    let mut summary = AppSummary::default();

    for (change, elapsed, offset) in [(100, 2_000, 3), (60, 1_000, 4)] {
        let second = second_of(change);
        summary
            .add(Kind::Counter, second, Some(elapsed), name(offset, 0))
            .unwrap();
    }

    let expected = Named {
        reading: Reading {
            value: 60,
            elapsed: 1_000,
        },
        name: name(4, 0),
    };
    assert_eq!(summary.high, Some(expected));
}

#[test]
fn an_app_s_equal_highs_keep_the_earliest() {
    // Goal: where two readings of an App tie, the highest names the earliest, so every merge keeps
    // the same one.
    // Method: add equal readings latest first.
    let mut summary = AppSummary::default();

    for name in [name(9, 0), name(2, 1)] {
        summary.add(Kind::Gauge, second_of(5), None, name).unwrap();
    }

    assert_eq!(summary.high.map(|high| high.name), Some(name(2, 1)));
}

#[test]
fn a_line_s_mean_counts_each_reading_once_across_files() {
    // Goal: two files that split a span give the mean of its readings, however many each read,
    // and the highest of both.
    // Method: merge a file of three readings and a file of one.
    let mut line = LineSummary::default();
    let mut later = LineSummary::default();
    for (offset, value) in [(0, 1.0), (1, 9.0), (2, 2.0)] {
        line.add(value, name(offset, 0));
    }
    later.add(4.0, name(3, 1));

    line.merge(&later);

    assert_eq!(line.mean(), Some(4.0));
    let high = High {
        value: 9.0,
        name: name(1, 0),
    };
    assert_eq!(line.high, Some(high));
    assert_eq!(LineSummary::<Name>::default().mean(), None);
}

#[test]
fn a_line_s_equal_highs_keep_the_earliest() {
    // Goal: where two readings of a line tie, the highest names the earliest, so every merge
    // keeps the same one.
    // Method: add equal readings latest first.
    let mut line = LineSummary::default();

    line.add(5.0, name(9, 0));
    line.add(5.0, name(2, 1));

    assert_eq!(line.high.map(|high| high.name), Some(name(2, 1)));
}

#[test]
fn a_line_s_sum_past_the_largest_float_stays_a_number() {
    // Goal: a minute whose readings only a fault could make still seals into a summary every
    // reader takes.
    // Method: add the largest float twice, write the summary and read it back.
    let mut line = LineSummary::default();
    line.add(f64::MAX, name(0, 0));
    line.add(f64::MAX, name(1, 0));

    assert_eq!(line.mean(), Some(f64::MAX / 2.0));
    assert_eq!(line_read_back(&line, 2), Ok(line));
}

#[test]
fn a_line_of_more_readings_than_the_span_s_seconds_is_refused() {
    // Goal: a mean counts at most one reading a second, so a count past them is damage.
    // Method: write a summary of two readings and read it as a span of one second and of two.
    let mut line = LineSummary::default();
    line.add(1.0, name(0, 0));
    line.add(3.0, name(1, 0));

    assert_eq!(line_read_back(&line, 2), Ok(line));
    assert_eq!(line_read_back(&line, 1), Err(Refusal));
}

/// `line` written into a column and read back as the summary of a span of `seconds` seconds.
fn line_read_back(line: &LineSummary, seconds: u64) -> Result<LineSummary, Refusal> {
    let mut bytes = [0; 128];
    let mut writer = Writer::new(&mut bytes);
    let written = super::line_summary_encode(line, &mut writer).unwrap();
    let length = writer.length();
    let mut cursor = Cursor::new(&bytes[..length]);

    let (read, values) = LineForm::Sum.decode(&mut cursor, seconds)?;

    assert_eq!(values, written);
    assert!(cursor.is_empty());
    Ok(read)
}

#[test]
fn what_two_apps_of_one_program_read_at_once_adds_up_but_for_the_time_withheld() {
    // Goal: a program two Apps run never seems withheld for longer than passed, nor for any time
    // another of its processes was read in, and one with no value still reads none.
    // Method: merge an App with a value and one withheld for two seconds, both ways round, then two
    // withheld for two and three seconds.
    let of = |second: AppSecond, elapsed: u64| {
        let mut summary = AppSummary::default();
        let elapsed = Some(elapsed);
        summary
            .add(Kind::Counter, second, elapsed, name(3, 0))
            .unwrap();
        summary
    };
    let withheld = AppSecond {
        unknown: 1,
        ..AppSecond::default()
    };
    let beside = |mut one: AppSummary, other: &AppSummary| {
        one.merge_beside(Kind::Counter, other).unwrap();
        one
    };
    let (read, short) = (of(second_of(60), 2_000), of(withheld, 2_000));
    let long = of(withheld, 3_000);

    for merged in [beside(read, &short), beside(short, &read)] {
        assert_eq!((merged.sum, merged.withheld, merged.partial), (60, 0, 1));
        assert_eq!(merged.high, read.high);
    }
    for merged in [beside(short, &long), beside(long, &short)] {
        assert_eq!((merged.withheld, merged.partial), (3_000, 2));
        assert_eq!(merged.high, None);
    }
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
    let expected = Named {
        reading: Reading {
            value: 7,
            elapsed: 500,
        },
        name: name(2, 1),
    };
    assert_eq!(forward.high, Some(expected));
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
                // Goal: a float that is not a number or is infinite is no part of a line's mean
                // and never its highest, since every reader refuses a summary that holds one.
                // Method: add the float and then 1.5.
                let mut line = LineSummary::default();

                line.add($value, name(3, 0));
                line.add(1.5, name(4, 0));

                assert_eq!(line.mean(), Some(1.5));
                assert_eq!(line.high.map(|high| high.name), Some(name(4, 0)));
            }
        )*
    };
}

not_finite_cases! {
    a_float_that_is_not_a_number_is_no_reading_of_a_line: f64::NAN;
    an_infinite_float_is_no_reading_of_a_line: f64::INFINITY;
    a_negative_infinite_float_is_no_reading_of_a_line: f64::NEG_INFINITY;
}
