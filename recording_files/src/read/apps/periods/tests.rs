use super::Packing;
use crate::Refusal;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::read::Evidence;
use crate::read::apps::packed::Rows;
use crate::summary::{AppSummary, Name, Named, Reading};

const START: u64 = 1_700_000_400; // starts ten minutes
const MINUTE: SpanTotals = SpanTotals {
    seconds: 60,
    elapsed_ns: 60_000_000_000,
};

#[test]
fn the_minutes_of_one_point_add_up_as_they_arrive_and_keep_the_highest_peak() {
    // Goal: a chart of ten-minute points draws all its minutes hold. Method: add an owner's last
    // two minutes of one point and the first of the next, and read the rows they were packed in.
    let totals = [MINUTE; 11];
    let mut packing = packing(&totals);

    packing.add(0, 8, &measured(8, 500), &|_| true).unwrap();
    packing.add(0, 9, &measured(9, 700), &|_| true).unwrap();
    packing.add(0, 10, &measured(10, 100), &|_| true).unwrap();
    packing.fold_end().unwrap();

    let both = AppSummary {
        sum: 1_200,
        evidence: Evidence {
            measured: 2,
            ..Evidence::default()
        },
        ..measured(9, 700)
    };
    assert_eq!(rows(packing), [(0, both), (1, measured(10, 100))]);
}

#[test]
fn a_point_counts_the_seconds_of_its_minutes_alone() {
    // Goal: a rate divides by the time the file covers. Method: leave a minute out of the first
    // point and every minute of the second, and read the points.
    let mut totals = [MINUTE; 30];
    totals[3] = SpanTotals::default();
    totals[10..20].fill(SpanTotals::default());

    let points = packing(&totals).points;

    let seconds: Vec<_> = (points.iter())
        .map(|point| (point.second, point.totals.seconds))
        .collect();
    assert_eq!(seconds, [(START, 540), (START + 1_200, 600)]);
}

#[test]
fn a_row_of_a_minute_that_holds_no_second_is_refused() {
    // Goal: a damaged file supplies no reading for time it did not cover. Method: add a row to a
    // minute whose header counts no second, though it claims time went by.
    let totals = [SpanTotals {
        seconds: 0,
        ..MINUTE
    }];

    let added = packing(&totals).add(0, 0, &measured(0, 500), &|_| true);

    assert_eq!(added, Err(Refusal));
}

#[test]
fn a_counter_withheld_for_longer_than_its_minute_is_refused() {
    // Goal: the time a range holds never falls below the time an App was withheld for. Method:
    // withhold a counter for a nanosecond more than the minute's.
    let withheld = AppSummary {
        withheld: MINUTE.elapsed_ns + 1,
        partial: 1,
        evidence: Evidence {
            missing: 1,
            ..Evidence::default()
        },
        ..AppSummary::default()
    };

    let added = packing(&[MINUTE]).add(0, 0, &withheld, &|_| true);

    assert_eq!(added, Err(Refusal));
}

#[test]
fn a_peak_that_names_no_reading_is_refused_though_a_higher_one_would_replace_it() {
    // Goal: every row of the file is checked, not only the peaks a chart draws. Method: name no
    // reading in the lower of two peaks of one point.
    let totals = [MINUTE; 2];
    let mut packing = packing(&totals);
    packing.add(0, 0, &measured(0, 700), &|_| true).unwrap();

    let added = packing.add(0, 1, &measured(1, 500), &|name| name != measured_name(1));

    assert_eq!(added, Err(Refusal));
}

fn packing(totals: &[SpanTotals]) -> Packing<'_> {
    let file = (START, Level::Minute, totals);
    let drawn = (Level::TenMinutes, &(0..u64::MAX));
    Packing::new(Kind::Counter, file, drawn, vec![false]).unwrap()
}

fn measured(minute: u32, value: i64) -> AppSummary {
    AppSummary {
        sum: value,
        evidence: Evidence {
            measured: 1,
            ..Evidence::default()
        },
        high: Some(Named {
            name: measured_name(minute),
            reading: Reading {
                value,
                elapsed: 1_000_000_000,
            },
        }),
        ..AppSummary::default()
    }
}

fn measured_name(minute: u32) -> Name {
    Name {
        offset: minute * 60,
        run: 0,
        part: 0,
        tick: u64::from(minute) * 60,
    }
}

fn rows(packing: Packing<'_>) -> Vec<(usize, AppSummary)> {
    let end = packing.bytes.len();
    let mut rows = Vec::new();
    Rows::new(packing.bytes)
        .read(0..end, 0..usize::MAX, |point, summary| {
            rows.push((point, *summary));
            Ok(())
        })
        .unwrap();
    rows
}
