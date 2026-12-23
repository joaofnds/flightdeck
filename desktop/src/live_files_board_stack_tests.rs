use super::{Passed, StackPoint, core_limits, memory_limits};
use crate::charts::board::Limit;

fn tops(limits: &[Limit]) -> Vec<f32> {
    limits.iter().map(|limit| limit.top).collect()
}

#[test]
fn a_processor_chart_may_end_at_a_few_cores_or_at_every_core() {
    // Goal: the chart of a busy Mac ends exactly at its cores, whatever their number.
    // Method: ask for a Mac of 18, one of 8, and one of 2 cores.
    assert_eq!(tops(&core_limits(18)), [3.0, 6.0, 12.0, 18.0]);
    assert_eq!(core_limits(18)[3], Limit::of(18.0, 6.0));
    assert_eq!(core_limits(8).last(), Some(&Limit::of(8.0, 2.0)));
    assert_eq!(tops(&core_limits(2)), [2.0]);
    assert_eq!(core_limits(0), []);
}

#[test]
fn a_memory_chart_ends_at_the_memory_the_mac_has() {
    // Goal: how full the memory is reads straight off the chart's height.
    // Method: ask for a Mac of 48 GB.
    assert_eq!(memory_limits(48 << 30), [Limit::of(48.0, 24.0)]);
}

#[test]
fn what_nobody_used_is_never_below_zero_and_never_guessed() {
    // Goal: counters read a moment apart draw no negative layer, and a missing one draws none.
    // Method: read the layers above the Mac, then each of the two missing.
    let point = |owners, total| StackPoint {
        owners,
        total,
        passed: Passed::ByCounters,
    };

    assert_eq!(point(Some(3.0), Some(2.0)).no_owner(), Some(0.0));
    assert_eq!(point(Some(3.0), Some(2.0)).whole(), Some(3.0));
    assert_eq!(point(None, Some(2.0)).no_owner(), None);
    assert_eq!(point(Some(3.0), None).no_owner(), None);
}
