//! Goal: the menu bar shows the Mac of the last seconds, and says when nobody read them.
//! Method: each test tells of a few seconds and asks what they come to.
use collector::files::told::LINES;

use super::*;

const SECOND: Duration = Duration::from_secs(1);

/// The readings of a second that read `values`, and nothing else.
pub(crate) fn readings(tick: u64, values: &[(Line, f64)]) -> Readings {
    let read = |line: Line| values.iter().find(|(read, _)| *read == line);
    Readings {
        tick,
        wall_second: 1_796_119_200 + tick,
        values: LINES.map(|line| read(line).map(|(_, value)| *value)),
    }
}

/// The last seconds of a recorder that told of one, which read `values`.
pub(crate) fn recent(values: &[(Line, f64)]) -> Recent {
    let mut recent = Recent::default();
    recent.take(Duration::ZERO, &readings(1, values));
    recent
}

/// The graphics readings of the ticks from the first on, told a second apart.
fn told(values: &[(u64, Option<f64>)]) -> Recent {
    let mut recent = Recent::default();
    for (tick, value) in values {
        let now = SECOND * u32::try_from(*tick).unwrap();
        let value = value.map(|value| (Line::GpuActive, value));
        recent.take(now, &readings(*tick, value.as_slice()));
    }
    recent
}

#[test]
fn a_mean_is_of_the_last_five_seconds() {
    let recent = told(&[
        (1, Some(90.0)),
        (2, Some(10.0)),
        (3, Some(20.0)),
        (4, Some(30.0)),
        (5, Some(40.0)),
        (6, Some(50.0)),
    ]);

    assert_eq!(recent.mean(Line::GpuActive), Some(30.0));
}

#[test]
fn a_mean_leaves_out_a_second_that_read_nothing() {
    let recent = told(&[(1, Some(10.0)), (2, None), (3, Some(30.0))]);

    assert_eq!(recent.mean(Line::GpuActive), Some(20.0));
}

#[test]
fn a_mean_of_seconds_that_read_nothing_is_missing() {
    let recent = told(&[(1, None), (2, None)]);

    assert_eq!(recent.mean(Line::GpuActive), None);
}

#[test]
fn a_second_from_before_a_long_gap_counts_no_more() {
    let recent = told(&[(1, Some(90.0)), (9, Some(10.0))]);

    assert_eq!(recent.mean(Line::GpuActive), Some(10.0));
}

#[test]
fn a_recorder_that_counts_from_the_start_again_begins_afresh() {
    let recent = told(&[(8, Some(90.0)), (1, Some(10.0))]);

    assert_eq!(recent.mean(Line::GpuActive), Some(10.0));
}

#[test]
fn the_newest_is_that_of_the_last_second_with_one() {
    let recent = told(&[(1, Some(10.0)), (2, Some(20.0)), (3, None)]);

    assert_eq!(recent.newest(Line::GpuActive), Some(20.0));
}

mod what_was_told {
    use super::*;

    #[test]
    fn stands_for_five_seconds() {
        assert!(told(&[(1, None)]).stands(6 * SECOND));
    }

    #[test]
    fn stands_no_longer_after_them() {
        assert!(!told(&[(1, None)]).stands(6 * SECOND + Duration::from_millis(1)));
    }

    #[test]
    fn stands_for_nothing_before_the_first_second() {
        assert!(!Recent::default().stands(Duration::ZERO));
    }
}
