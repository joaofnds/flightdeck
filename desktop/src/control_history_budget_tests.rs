use super::{Sample, report};

const SECOND: u64 = 1_000_000_000;

fn sample(second: u64, recorder_ns: u64, helper_ns: u64) -> Sample {
    Sample {
        start_ns: second * SECOND,
        end_ns: second * SECOND,
        recorder_ns,
        helper_ns,
        cycles: 2 * recorder_ns + helper_ns,
    }
}

#[test]
fn a_minute_crossing_the_boundary_fails_at_exactly_three_seconds() {
    // Split the cost evenly across two clock minutes and two processes.
    let samples = [
        sample(0, 0, 0),
        sample(29, 0, 0),
        sample(30, 1_500_000_000, 0),
        sample(60, 1_500_000_000, 0),
        sample(89, 1_500_000_000, 1_500_000_000),
        sample(120, 1_500_000_000, 1_500_000_000),
    ];

    let result = report(&samples, 0, 120 * SECOND, &[], true).unwrap();

    assert_eq!(result["verdict"], "fail");
    let worst = &result["rolling_minute"]["lower"];
    assert_eq!(worst["from_ns"], 29 * SECOND);
    assert_eq!(worst["to_ns"], 89 * SECOND);
    assert_eq!(worst["combined_ns"], 3 * SECOND);
    assert_eq!(worst["helper_ns"], 1_500_000_000);
    assert_eq!(result["last_minute"]["verdict"], "pass");
}

#[test]
fn the_largest_possible_minute_can_start_between_observations() {
    // Only the open interval between seconds zero and one can include both rises.
    let samples = [
        sample(0, 0, 0),
        sample(1, SECOND, 0),
        sample(60, SECOND, 0),
        sample(61, SECOND, 2 * SECOND),
    ];

    let result = report(&samples, 0, 61 * SECOND, &[], true).unwrap();

    let minute = &result["rolling_minute"];
    assert_eq!(minute["verdict"], "inconclusive");
    assert_eq!(minute["upper"]["combined_ns"], 3 * SECOND);
    assert_eq!(minute["lower"]["combined_ns"], 2 * SECOND);
    assert_eq!(minute["lower"]["cycles_max"], 2 * SECOND);
    assert_eq!(minute["upper"]["cycles_min"], 0);
    assert_eq!(minute["upper"]["cycles_max"], 4 * SECOND);
    assert_eq!(result["max_gap_ns"], 59 * SECOND);
}

#[test]
fn an_uncertain_read_spanning_the_burst_cannot_prove_a_failure() {
    // A counter read that straddles the end could include later work.
    let samples = [
        sample(0, 0, 0),
        Sample {
            start_ns: SECOND - 5,
            end_ns: SECOND + 7,
            ..sample(1, 50_000_000, 0)
        },
        sample(2, 70_000_000, 0),
    ];

    let result = report(&samples, 0, 2 * SECOND, &[(0, SECOND, 100_000)], false).unwrap();

    assert_eq!(result["verdict"], "smoke");
    assert_eq!(result["bursts"][0]["verdict"], "inconclusive");
    assert_eq!(result["bursts"][0]["lower"]["combined_ns"], 0);
    assert_eq!(result["bursts"][0]["upper"]["combined_ns"], 70_000_000);
    assert!(result["rolling_minute"].is_null());
}

#[test]
fn bursts_use_exact_cpu_and_actual_event_counts() {
    // Cross each tier by one event and the first CPU limit by one nanosecond.
    let samples = [
        sample(0, 0, 0),
        sample(1, 49_999_999, 0),
        sample(2, 124_999_999, 0),
        sample(3, 224_999_999, 0),
        sample(4, 424_999_999, 0),
    ];
    let bursts = [
        (0, SECOND, 100_000),
        (SECOND, 2 * SECOND, 100_001),
        (2 * SECOND, 3 * SECOND, 200_001),
        (3 * SECOND, 4 * SECOND, 300_001),
    ];

    let result = report(&samples, 0, 4 * SECOND, &bursts, false).unwrap();

    assert_eq!(result["verdict"], "smoke");
    assert_eq!(result["measured_verdict"], "fail");
    let rows = &result["bursts"];
    assert_eq!(rows[0]["verdict"], "pass");
    assert_eq!(rows[0]["upper"]["cpu_ppm"], 50_000);
    assert_eq!(rows[1]["verdict"], "fail");
    assert_eq!(rows[2]["verdict"], "fail");
    assert!(rows[3]["limit_ppm"].is_null());
}

#[test]
fn only_a_complete_run_with_recovery_can_pass() {
    // Hold the exact burst schedule and move the finish across the recovery boundary.
    let samples: Vec<_> = (0..=301 * 50)
        .map(|index| Sample {
            start_ns: index * 20_000_000,
            end_ns: index * 20_000_000,
            recorder_ns: index * 600_000,
            helper_ns: index * 200_000,
            cycles: index * 2_000_000,
        })
        .collect();
    let bursts = super::TARGETS;
    let intervals: Vec<_> = (236..242)
        .zip(bursts)
        .map(|(second, events)| ((second - 1) * SECOND, second * SECOND, events))
        .collect();

    let run =
        |duration, intervals| report(&samples, 0, duration * SECOND, intervals, true).unwrap();

    let complete = run(301, &intervals);
    assert_eq!(complete["verdict"], "pass");
    assert_eq!(complete["rolling_minute"]["lower"]["cpu_ppm"], 40_000);
    assert_eq!(complete["rolling_minute"]["upper"]["cpu_ppm"], 40_014);
    assert_eq!(
        complete["recovery_minute"]["upper"]["from_ns"],
        241 * SECOND
    );
    assert_eq!(run(300, &intervals)["verdict"], "inconclusive");
    assert_eq!(run(301, &intervals[..5])["verdict"], "inconclusive");
    let mut excess = intervals.clone();
    excess[2].2 += 1;
    assert_eq!(run(301, &excess)["verdict"], "inconclusive");
}

#[test]
fn a_short_trial_with_a_complete_recovery_minute_stays_inconclusive() {
    // The full injection sequence and recovery fit without five minutes of observations.
    let samples = [sample(0, 0, 0), sample(299, 2_000, 1_000)];
    let intervals: Vec<_> = (1..=6)
        .zip(super::TARGETS)
        .map(|(second, events)| ((second - 1) * SECOND, second * SECOND, events))
        .collect();

    let trial = report(&samples, 0, 299 * SECOND, &intervals, true).unwrap();

    assert_eq!(trial["verdict"], "inconclusive");
    assert_eq!(trial["recovery_minute"]["verdict"], "pass");
}

#[test]
fn reversed_counters_and_unbracketed_intervals_are_invalid() {
    // Break only the helper counter, then leave the final boundary unobserved.
    let first = sample(0, 0, 1);
    assert!(report(&[first, sample(1, 2, 0)], 0, SECOND, &[], false).is_err());
    assert!(report(&[first, sample(1, 2, 1)], 0, SECOND + 1, &[], false).is_err());
}

#[test]
fn startup_shutdown_and_an_unmetered_builder_can_each_prevent_a_pass() {
    // At 2% steady use the unobserved lifetime edges can still put a
    // minute above 5%. An earlier, definite failure always survives.
    let check = |startup, shutdown, builder, initial| {
        let samples: Vec<_> = (0..=120)
            .map(|tick| sample(tick, startup + tick * 20_000_000, 0))
            .collect();
        let mut result = serde_json::json!({"verdict":initial,"from_ns":0,"to_ns":120*SECOND});
        let lifetime = startup + 2_400_000_000 + shutdown;
        super::include_edges(&mut result, &samples, lifetime, builder).unwrap();
        result["verdict"].clone()
    };

    assert_eq!(check(0, 0, false, "pass"), "pass");
    assert_eq!(check(1_800_000_000, 0, false, "pass"), "inconclusive");
    assert_eq!(check(0, 1_799_998_000, false, "pass"), "inconclusive");
    assert_eq!(check(0, 0, true, "pass"), "inconclusive");
    assert_eq!(check(0, 0, true, "fail"), "fail");
}

#[test]
fn the_marker_can_put_the_startup_minute_over_budget() {
    // The marker is already reaped before polling starts. Its cost
    // survives in the lifetime total, outside both live counters.
    let samples = [
        sample(0, 0, 0),
        sample(60, 2_999_900_000, 0),
        sample(120, 3_000_000_000, 0),
    ];
    let mut result = serde_json::json!({"verdict":"pass","from_ns":0,"to_ns":120*SECOND});
    super::include_edges(&mut result, &samples, 3_000_200_000, false).unwrap();
    assert_eq!(result["startup_upper_ns"], 3_000_102_000_u64);
    assert_eq!(result["verdict"], "inconclusive");
}

#[test]
fn a_late_poll_cannot_shorten_the_shutdown_minute() {
    // A poll a second past the last cut misses the start of the minute
    // if it becomes the reference for charging outstanding work.
    let samples = [
        sample(0, 0, 0),
        sample(60, 0, 0),
        sample(61, 40_000_000, 0),
        sample(120, 2_980_000_000, 0),
        sample(121, 3_010_000_000, 0),
    ];
    let mut result = serde_json::json!({"verdict":"pass","from_ns":0,"to_ns":120*SECOND});
    super::include_edges(&mut result, &samples, 3_010_000_000, false).unwrap();
    assert_eq!(result["shutdown_upper_ns"], 3_010_002_000_u64);
    assert_eq!(result["verdict"], "inconclusive");
}
