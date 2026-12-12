use super::*;

#[test]
fn eight_pairs_bracket_the_next_sweep() {
    // Keep the experiment's phase offsets stable by checking the two delayed lanes.
    let [early, late] = schedule("early").unwrap();

    assert_eq!(early.start_ms, 90);
    assert_eq!(late.start_ms, 810);
    for lane in [early, late] {
        assert_eq!(lane.count, 8);
        assert_eq!(lane.reap_after_ms, 740);
        assert!(lane.name.len() <= 15);
    }
}

#[test]
fn swapping_changes_only_the_executable_names() {
    // Goal: neither phase gets different work or a different reap delay when the names change.
    // Method: compare both schedules after exchanging their two executable names.
    let mut baseline = schedule("early").unwrap();

    let swapped = schedule("swapped").unwrap();

    assert_ne!(baseline[0].name, baseline[1].name);
    let [early, late] = &mut baseline;
    std::mem::swap(&mut early.name, &mut late.name);
    assert_eq!(swapped, baseline);
}

#[test]
fn immediate_reaping_keeps_the_same_launch_times_and_the_swapped_names() {
    // Goal: only reaping changes between arms. Method: compare with the swapped control.
    let mut baseline = schedule("swapped").unwrap();
    baseline[0].reap_after_ms = 0;
    baseline[1].reap_after_ms = 0;

    assert_eq!(schedule("immediate-swapped").unwrap(), baseline);
}

#[test]
fn both_long_jobs_start_together_under_one_name() {
    // Goal: the table sees one executable. Method: compare the two long jobs' schedules.
    let [heavy, light] = schedule("pair").unwrap();

    assert_eq!(heavy.name, light.name);
    assert_eq!(heavy.start_ms, light.start_ms);
    assert_ne!(heavy.cohort, light.cohort);
    assert_eq!(heavy.count, 1);
    assert_eq!(light.count, 1);
}

#[test]
fn wait_usage_keeps_the_fractional_second_in_microseconds() {
    // Goal: a parent's CPU reference has native precision. Method: convert a known timeval.
    let time = Timeval {
        tv_sec: 1,
        tv_usec: 19,
    };

    assert_eq!(time.microseconds().unwrap(), 1_000_019);
}

#[test]
fn invalid_wait_usage_never_becomes_a_cpu_measurement() {
    // Exercise both field boundaries and a sum outside the reported width.
    for (tv_sec, tv_usec) in [(-1, 0), (0, -1), (0, 1_000_000), (i64::MAX, 1)] {
        assert!(Timeval { tv_sec, tv_usec }.microseconds().is_err());
    }
}
