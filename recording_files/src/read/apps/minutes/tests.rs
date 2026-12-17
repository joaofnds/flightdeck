use super::{Minutes, Row};
use crate::read::Evidence;
use crate::summary::{AppSummary, Name, Named, Reading};

const PEAK: Named = Named {
    name: Name {
        offset: 3_599,
        run: 3,
        part: u32::MAX,
        tick: u64::MAX,
    },
    reading: Reading {
        value: 1_000_000_000,
        elapsed: 1_u64 << 32,
    },
};

#[test]
fn the_last_minute_keeps_the_exact_peak_and_measured_count() {
    // A peak may come from a later part of a run with more than 2^32 ticks.
    let summary = AppSummary {
        sum: 1_000_000_000,
        evidence: Evidence {
            measured: 100_000,
            ..Evidence::default()
        },
        high: Some(PEAK),
        ..AppSummary::default()
    };
    let mut details = Vec::new();

    let row = Row::new(59, &summary, &mut details);

    assert_eq!(row.summary(&details), summary);
    assert_eq!(row.point, 59);
    assert!(details.is_empty());
}

#[test]
fn an_empty_minute_cannot_supply_elapsed_time_for_a_withheld_counter() {
    // A summary with no peak still gets a point. Without a recorded second its
    // duration is zero, even when a damaged header claims one nanosecond.
    use super::super::check_span;
    use crate::machine::Kind;
    use crate::minute::SpanTotals;
    let summary = AppSummary {
        withheld: 1,
        partial: 1,
        evidence: Evidence {
            missing: 1,
            ..Evidence::default()
        },
        ..AppSummary::default()
    };
    let totals = [SpanTotals {
        seconds: 0,
        elapsed_ns: 1,
    }];
    let mut details = Vec::new();
    let mut rows = [Row::new(0, &summary, &mut details)];

    let points = super::read_points(0, &totals, &[true], &mut rows);

    assert!(check_span(Kind::Counter, points[0].totals, &rows[0].summary(&details)).is_err());
}

#[test]
fn losses_in_every_minute_fit_without_storing_any_peak_twice() {
    // Keep distinct loss counts with and without a measured reading. Selecting the
    // last two minutes must find the right counts after skipping the earlier rows.
    let missing = AppSummary {
        withheld: 60,
        partial: 3,
        evidence: Evidence {
            measured: 0,
            missing: 1,
            refused: 2,
            dropped: 1,
        },
        ..AppSummary::default()
    };
    let mixed = AppSummary {
        sum: 1_000_000_000,
        high: Some(PEAK),
        withheld: 1,
        partial: 1,
        evidence: Evidence {
            measured: 3,
            missing: 0,
            refused: 1,
            dropped: 0,
        },
    };
    let mut details = Vec::new();
    let mut rows: Vec<_> = (0..59)
        .map(|point| Row::new(point, &missing, &mut details))
        .collect();
    rows.push(Row::new(59, &mixed, &mut details));
    let minutes = Minutes {
        rows: rows.into_boxed_slice(),
        details: details.into_boxed_slice(),
    };
    let mut taken = Vec::new();

    minutes
        .read(0..60, 58..60, |point, summary| {
            taken.push((point, *summary));
            Ok(())
        })
        .unwrap();

    assert_eq!(taken, [(58, missing), (59, mixed)]);
    assert!(minutes.kept_bytes() <= 60 * 96);
    assert!(minutes.highs_match(|name| name == PEAK.name));
    assert!(!minutes.highs_match(|_| false));
}
