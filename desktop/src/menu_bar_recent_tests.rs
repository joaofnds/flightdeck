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

mod each_core {
    use super::*;

    /// How busy each core was over ticks that told `lines` after their readings.
    fn cores(lines: &[(u64, &str)]) -> Vec<Option<f64>> {
        let mut recent = Recent::default();
        for (tick, busy) in lines {
            recent.take(Duration::ZERO, &readings(*tick, &[]));
            if let Some(cores) = Cores::parse(&format!("cores 1 {busy}")) {
                recent.take_cores(&cores);
            }
        }
        recent.cores()
    }

    #[test]
    fn has_the_mean_of_its_own_seconds() {
        let cores = cores(&[(1, "1 0 100"), (2, "2 50 50")]);

        assert_eq!(cores, [Some(0.25), Some(0.75)]);
    }

    #[test]
    fn that_a_second_lacks_has_the_mean_of_the_others() {
        assert_eq!(cores(&[(1, "1 30"), (2, "2 -")]), [Some(0.3)]);
    }

    #[test]
    fn that_no_second_read_is_missing() {
        assert_eq!(cores(&[(1, "1 30 -")]), [Some(0.3), None]);
    }

    #[test]
    fn counts_no_second_from_before_a_long_gap() {
        assert_eq!(cores(&[(1, "1 90"), (9, "9 10")]), [Some(0.1)]);
    }

    #[test]
    fn is_unknown_once_the_seconds_that_told_it_passed() {
        assert_eq!(cores(&[(1, "1 90"), (9, "")]), []);
    }

    #[test]
    fn begins_afresh_with_a_recorder_that_counts_from_the_start_again() {
        assert_eq!(cores(&[(3, "3 90"), (1, "1 10")]), [Some(0.1)]);
    }

    #[test]
    fn told_twice_counts_once() {
        let mut recent = Recent::default();
        recent.take(Duration::ZERO, &readings(1, &[]));

        recent.take_cores(&Cores::parse("cores 1 1 90").unwrap());
        recent.take_cores(&Cores::parse("cores 1 1 10").unwrap());

        assert_eq!(recent.cores(), [Some(0.9)]);
    }

    #[test]
    fn of_another_second_than_the_newest_is_left_out() {
        assert_eq!(cores(&[(2, "1 90")]), []);
    }
}

mod the_seconds_a_graph_takes {
    use super::*;

    const NONE: [u64; 0] = [];

    /// A recorder that told of `ticks`, and of what the Apps did in all of them but
    /// `lost`, which the pipe had no room for.
    fn told_of(ticks: impl IntoIterator<Item = u64>, lost: &[u64]) -> Recent {
        let mut recent = Recent::default();
        for tick in ticks {
            recent.take(Duration::ZERO, &readings(tick, &[]));
            if !lost.contains(&tick) {
                recent.take_apps(&apps(tick));
            }
        }
        recent
    }

    fn apps(tick: u64) -> Apps {
        line(&format!("{tick} 1000000000 0 0"))
    }

    fn line(told: &str) -> Apps {
        Apps::parse(&format!("apps 1 {told}")).unwrap()
    }

    /// A second that three lines tell of.
    const LINES_OF_ONE: [&str; 3] = [
        "1 1000000000 4 9 a:90 b:80",
        "1 1000000000 4 9 c:20",
        "1 1000000000 4 9 d:12",
    ];

    /// The Apps of a second and what the others did, by `lines` in the order they came.
    fn worked(lines: &[&str]) -> Option<(Vec<u64>, i64)> {
        let mut recent = Recent::default();
        recent.take(Duration::ZERO, &readings(1, &[]));
        for told in lines {
            recent.take_apps(&line(told));
        }
        let told = recent.last(1, 1).pop()?.apps;
        let apps = told.apps.iter().map(|(app, _)| app.0);
        Some((apps.collect(), told.others_ns))
    }

    #[test]
    fn have_the_apps_of_all_their_lines() {
        assert_eq!(worked(&LINES_OF_ONE), Some((vec![10, 11, 12, 13], 9)));
    }

    #[test]
    fn are_none_without_their_first_line() {
        assert_eq!(worked(&LINES_OF_ONE[1..]), None);
    }

    #[test]
    fn are_none_until_their_last_line_came() {
        assert_eq!(worked(&LINES_OF_ONE[..2]), None);
    }

    #[test]
    fn take_no_more_apps_than_they_have() {
        let [first, ..] = LINES_OF_ONE;
        let mut lines = LINES_OF_ONE.to_vec();
        lines.push(first);

        assert_eq!(worked(&lines), Some((vec![10, 11, 12, 13], 9)));
    }

    /// The ticks of the last three seconds of `recent` up to `tick`.
    fn last(recent: &Recent, tick: u64) -> Vec<u64> {
        let told = recent.last(tick, 3);
        told.iter().map(|told| told.readings.tick).collect()
    }

    #[test]
    fn are_the_last_ones() {
        assert_eq!(last(&told_of(1..=9, &[]), 9), [7, 8, 9]);
    }

    #[test]
    fn are_all_before_as_many_were_told() {
        assert_eq!(last(&told_of(1..=2, &[]), 2), [1, 2]);
    }

    #[test]
    fn are_those_after_one_that_was_not_told_whole() {
        assert_eq!(last(&told_of(1..=9, &[7]), 9), [8, 9]);
    }

    #[test]
    fn are_those_after_a_tick_the_recorder_missed() {
        assert_eq!(last(&told_of([1, 2, 4, 5], &[]), 5), [4, 5]);
    }

    #[test]
    fn are_those_after_a_missed_tick_that_a_clock_set_back_hides() {
        let mut recent = told_of(1..=2, &[]);
        let next = Readings {
            tick: 4,
            ..readings(3, &[])
        };
        recent.take(Duration::ZERO, &next);
        recent.take_apps(&apps(4));

        assert_eq!(last(&recent, 4), [4]);
    }

    #[test]
    fn are_none_while_the_newest_is_not_told_whole() {
        assert_eq!(last(&told_of(1..=9, &[9]), 9), NONE);
    }

    #[test]
    fn are_none_while_the_newest_written_is_yet_to_be_told() {
        // The recorder says that it wrote a tick before it tells what the tick read.
        assert_eq!(last(&told_of(1..=9, &[]), 10), NONE);
    }

    #[test]
    fn are_those_after_a_clock_that_was_set() {
        let mut recent = told_of(1..=2, &[]);
        let set = Readings {
            wall_second: 1_796_119_900,
            ..readings(3, &[])
        };
        recent.take(Duration::ZERO, &set);
        recent.take_apps(&apps(3));

        assert_eq!(last(&recent, 3), [3]);
    }

    #[test]
    fn are_those_the_clock_named_once() {
        // Set back by three seconds at tick 6, it names those of ticks 3 to 5 again.
        let mut recent = told_of(1..=5, &[]);
        for tick in 6..=10 {
            let set = Readings {
                tick,
                ..readings(tick - 3, &[])
            };
            recent.take(Duration::ZERO, &set);
            recent.take_apps(&apps(tick));
        }

        assert_eq!(last(&recent, 8), NONE);
        assert_eq!(last(&recent, 10), [9, 10]);
    }

    #[test]
    fn go_once_no_graph_reaches_back_to_them() {
        let recent = told_of(1..=HELD_SECONDS + 5, &[]);

        let held = usize::try_from(HELD_SECONDS).unwrap();
        assert_eq!(recent.last(HELD_SECONDS + 5, held + 1).len(), held);
    }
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
