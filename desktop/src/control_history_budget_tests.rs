use super::{Burst, FULL_SPEED_HZ, Readings, Sample, Totals};
use collector::benchmark::{Children, ListingRead, Workload};

fn report(
    samples: &[Sample],
    from: u64,
    to: u64,
    bursts: &[Burst],
    full: bool,
) -> Result<serde_json::Value, String> {
    let last = samples.last().unwrap();
    let totals = Totals {
        lifetime_ns: last.recorder_ns + last.helper_ns,
        missing_queries: 0,
        builder: false,
        workload: if full {
            Workload::Full
        } else {
            Workload::Smoke
        },
        listings: &[],
    };
    super::report(&at_full_speed(samples), from, to, bursts, totals)
}

const SECOND: u64 = 1_000_000_000;

/// The same readings with the cycles the two metered processes take where every core they run on
/// turns at full speed, so that 50 ms in a second is exactly 5% of it.
fn at_full_speed(samples: &[Sample]) -> Vec<Sample> {
    at_clock(samples, FULL_SPEED_HZ)
}

fn at_clock(samples: &[Sample], hz: u64) -> Vec<Sample> {
    samples
        .iter()
        .map(|sample| Sample {
            cycles: cycles_of(sample.recorder_ns + sample.helper_ns, hz),
            ..*sample
        })
        .collect()
}

fn cycles_of(ns: u64, hz: u64) -> u64 {
    u64::try_from(u128::from(ns) * u128::from(hz) / u128::from(SECOND)).unwrap()
}

/// A burst whose events arrive just before `second`.
fn burst(second: u64, events: u64) -> Burst {
    Burst {
        cuts_ns: std::array::from_fn(|cut| (second - 1 + u64::try_from(cut).unwrap()) * SECOND),
        events,
    }
}

fn edges(samples: &[Sample], lifetime_ns: u64, builder: bool, initial: &str) -> serde_json::Value {
    let totals = Totals {
        lifetime_ns,
        missing_queries: 0,
        builder,
        workload: Workload::Full,
        listings: &[],
    };
    let mut result = serde_json::json!({"verdict":initial});
    Readings::new(&at_full_speed(samples), &totals)
        .unwrap()
        .include_edges(&mut result, 0, 120 * SECOND, builder)
        .unwrap();
    result
}

fn sample(second: u64, recorder_ns: u64, helper_ns: u64) -> Sample {
    Sample {
        start_ns: second * SECOND,
        end_ns: second * SECOND,
        recorder_ns,
        helper_ns,
        cycles: 0,
        children: Children::Pending,
    }
}

fn trial_samples() -> Vec<Sample> {
    (0..=330)
        .map(|tick| sample(tick, tick * 10_000_000, tick * 10_000_000))
        .collect()
}

fn trial(samples: &[Sample], lifetime: u64) -> serde_json::Value {
    trial_with_gaps(samples, lifetime, 0)
}

fn trial_with_gaps(samples: &[Sample], lifetime: u64, missing_queries: u16) -> serde_json::Value {
    trial_of(samples, lifetime, missing_queries, &[]).unwrap()
}

fn trial_of(
    samples: &[Sample],
    lifetime_ns: u64,
    missing_queries: u16,
    listings: &[ListingRead],
) -> Result<serde_json::Value, String> {
    let bursts: Vec<_> = [68, 97, 129, 155, 178, 213]
        .into_iter()
        .zip(super::TARGETS)
        .map(|(tick, events)| burst(tick, events))
        .collect();
    let totals = Totals {
        lifetime_ns,
        missing_queries,
        builder: false,
        workload: Workload::Full,
        listings,
    };
    super::report(&at_full_speed(samples), 0, 330 * SECOND, &bursts, totals)
}

/// A listing under way at every cut from 60 to 100, which spans the first two bursts.
fn listing_across_two_bursts(cpu: u64) -> Vec<Sample> {
    listing_across(60..=100, cpu)
}

/// A listing under way at every cut of `cuts`, with 20 ms already reaped before it. It ends
/// having used `cpu`, which the next idle cut shows.
fn listing_across(cuts: std::ops::RangeInclusive<usize>, cpu: u64) -> Vec<Sample> {
    let mut samples = trial_samples();
    for (tick, reading) in samples.iter_mut().enumerate() {
        reading.children = if cuts.contains(&tick) {
            Children::Live {
                pid: LISTING,
                reaped: REAPED,
                listed: 0,
                resting: false,
            }
        } else if tick < *cuts.start() {
            Children::Reaped(REAPED)
        } else {
            Children::Reaped(REAPED + cpu)
        };
    }
    samples
}

/// Every cut finds the listing at rest, with `last_listed` as its last TIME.
fn rest(cuts: &mut [Sample], last_listed: u64) {
    for cut in cuts {
        cut.children = Children::Live {
            pid: LISTING,
            reaped: REAPED,
            listed: last_listed,
            resting: true,
        };
    }
}

/// The most CPU of other children that the first burst, between cuts 67 and 68, may hold.
fn first_burst_children(samples: &[Sample]) -> u64 {
    let result = trial(samples, 6_600_000_000 + REAPED + 460_000_000);
    result["bursts"][0]["arrival"]["upper"]["other_children_ns"]
        .as_u64()
        .unwrap()
}

const LISTING: i32 = 42;
const REAPED: u64 = 20_000_000;

/// Read a third of the way through the second after cut `tick`.
fn listing_read(tick: u64, pid: i32, hundredths: u64) -> ListingRead {
    ListingRead {
        pid,
        start: tick * SECOND + SECOND / 3,
        end: tick * SECOND + SECOND / 3 + 5_000_000,
        cpu_min: hundredths * 10_000_000 - 5_000_000,
        cpu_max: hundredths * 10_000_000 + 5_000_000,
    }
}

/// The worst minute of two in which the recorder works `busy_ns` of every second on a core that
/// turns at `hz`.
fn steady_minute(busy_ns: u64, hz: u64) -> serde_json::Value {
    steady(busy_ns, hz).unwrap()["rolling_minute"].take()
}

fn steady(busy_ns: u64, hz: u64) -> Result<serde_json::Value, String> {
    let samples: Vec<_> = (0..=120)
        .map(|tick| sample(tick, tick * busy_ns, 0))
        .collect();
    let totals = Totals {
        lifetime_ns: 120 * busy_ns,
        missing_queries: 0,
        builder: false,
        workload: Workload::Full,
        listings: &[],
    };
    super::report(&at_clock(&samples, hz), 0, 120 * SECOND, &[], totals)
}

#[test]
fn the_worst_minute_of_each_bound_is_the_one_with_the_most_cycles_in_it() {
    // Goal: the minute the lower bound names may hold more time than the one the upper names.
    // Method: in the first minute the recorder works 80 ms a second at half of full speed. In the
    // second it works 35 ms at full speed beside a child's 10 ms, whose clock is unknown.
    let samples: Vec<_> = (0..=120)
        .map(|tick: u64| {
            let [slow, fast] = [tick.min(60), tick.saturating_sub(60)];
            Sample {
                cycles: cycles_of(slow * 40_000_000 + fast * 35_000_000, FULL_SPEED_HZ),
                children: Children::Reaped(fast * 10_000_000),
                ..sample(tick, slow * 80_000_000 + fast * 35_000_000, 0)
            }
        })
        .collect();
    let totals = Totals {
        lifetime_ns: 60 * (80_000_000 + 45_000_000),
        missing_queries: 0,
        builder: false,
        workload: Workload::Full,
        listings: &[],
    };

    let report = super::report(&samples, 0, 120 * SECOND, &[], totals).unwrap();

    let minute = &report["rolling_minute"];
    assert_eq!(minute["lower"]["from_ns"], 0);
    assert_eq!(minute["lower"]["combined_ns"], 60 * 80_000_000_u64);
    // An upper bound reaches back to the reading before its minute, which adds one slow second.
    let recorder = 80_000_000 + 60 * 35_000_000_u64;
    assert_eq!(minute["upper"]["recorder_ns"], recorder);
    assert_eq!(minute["verdict"], "pass");
}

#[test]
fn work_a_slow_core_takes_long_over_passes_where_it_fits_at_full_speed() {
    // Goal: the limit counts work, so the cores macOS picks do not decide the verdict.
    // Method: 80 ms a second at half of full speed is the work of 40 ms at full speed.
    let minute = steady_minute(80_000_000, FULL_SPEED_HZ / 2);

    assert_eq!(minute["verdict"], "pass");
    assert_eq!(minute["lower"]["cpu_ppm"], 80_000);
    assert_eq!(minute["lower"]["full_speed_ppm"], 40_000);
}

#[test]
fn work_a_faster_core_is_quick_over_fails_where_it_does_not_fit_at_full_speed() {
    // Goal: a core faster than the one the limit is stated in hides no work.
    // Method: 48 ms a second at 1.1 times full speed is the work of 52.8 ms at full speed.
    let minute = steady_minute(48_000_000, FULL_SPEED_HZ / 10 * 11);

    assert_eq!(minute["verdict"], "fail");
    assert_eq!(minute["lower"]["cpu_ppm"], 48_000);
    assert_eq!(minute["lower"]["full_speed_ppm"], 52_800);
}

#[test]
fn a_counter_that_misses_cycles_is_refused_instead_of_judged() {
    // Goal: a Mac that gives no cycles, or part of them, never passes for its missing work.
    // Method: count a clock just under the slowest any core of the chip turns at.
    let refused = steady(10_000_000, 1_307_000_000).unwrap_err();

    assert_eq!(
        refused,
        "macOS counted 1568400000 cycles where the slowest core turns 1569600000"
    );
}

#[test]
fn a_child_counts_as_run_on_the_slowest_core_at_least_and_the_fastest_at_most() {
    // Goal: macOS gives a child's time and not its cycles, so the clock it ran at stays open.
    // Method: place 100 ms of a child in the first burst, whose other processes take 20 ms.
    let mut samples = trial_samples();
    samples[67].children = Children::Reaped(0);
    samples[68].children = Children::Reaped(100_000_000);

    let result = trial(&samples, 6_700_000_000);

    let burst = &result["bursts"][0]["arrival"];
    assert_eq!(burst["lower"]["cycles"], 87_600_000 + 130_799_998);
    assert_eq!(burst["upper"]["cycles"], 87_600_000 + 460_800_005);
    assert_eq!(burst["verdict"], "inconclusive");
}

#[test]
fn a_missing_traffic_query_prevents_a_pass_but_cannot_hide_an_overrun() {
    // Keep every cut and burst fixed. Lose one query, then add CPU at the first burst.
    let mut samples = trial_samples();
    assert_eq!(trial(&samples, 6_600_000_000)["verdict"], "pass");
    let incomplete = trial_with_gaps(&samples, 6_600_000_000, 1);
    assert_eq!(incomplete["missing_network_queries"], 1);
    assert_eq!(incomplete["complete"], false);
    assert_eq!(incomplete["verdict"], "inconclusive");

    for reading in &mut samples[68..] {
        reading.recorder_ns += 40_000_000;
    }
    let over = trial_with_gaps(&samples, 6_640_000_000, 1);
    assert_eq!(over["verdict"], "fail");
}

#[test]
fn a_child_can_push_a_burst_over_budget_even_when_both_edges_pass() {
    // Of the 80 ms that could fall in the first burst, only 40 ms are located.
    let mut samples = trial_samples();
    for reading in &mut samples[68..] {
        reading.recorder_ns += 20_000_000;
    }

    let result = trial(&samples, 6_660_000_000);

    assert_eq!(result["verdict"], "inconclusive");
    assert_eq!(result["bursts"][0]["verdict"], "inconclusive");
    assert_eq!(
        result["bursts"][0]["arrival"]["lower"]["combined_ns"],
        40_000_000
    );
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["combined_ns"],
        80_000_001
    );

    samples[67].children = Children::Reaped(0);
    samples[68].children = Children::Reaped(40_000_000);
    let located = trial(&samples, 6_660_000_000);
    assert_eq!(located["bursts"][0]["verdict"], "fail");
    assert_eq!(located["verdict"], "fail");
}

#[test]
fn an_unlocated_child_can_push_a_busy_interior_minute_over_budget() {
    // The known work in seconds 230 through 290 takes 2.88 seconds.
    let mut samples: Vec<_> = (0..=330 * 50)
        .map(|index| Sample {
            start_ns: index * 20_000_000,
            end_ns: index * 20_000_000,
            recorder_ns: index * 200_000,
            helper_ns: index * 200_000,
            children: Children::Pending,
            cycles: 0,
        })
        .collect();
    for reading in &mut samples {
        let elapsed = reading.end_ns.saturating_sub(230 * SECOND).min(60 * SECOND);
        reading.recorder_ns += elapsed * 28 / 1000;
    }

    let result = trial(&samples, 8_700_000_000);

    assert_eq!(result["verdict"], "inconclusive");
    assert_eq!(
        result["rolling_minute"]["lower"]["combined_ns"],
        2_880_000_000_u64
    );
    // A window between polls can include one extra 20 ms of steady activity.
    assert_eq!(
        result["rolling_minute"]["upper"]["combined_ns"],
        3_300_400_001_u64
    );
    assert_eq!(result["recovery_minute"]["verdict"], "pass");

    samples[250 * 50].children = Children::Reaped(0);
    samples[251 * 50].children = Children::Reaped(420_000_000);
    let located = trial(&samples, 8_700_000_000);
    assert_eq!(
        located["rolling_minute"]["lower"]["combined_ns"],
        3_299_999_999_u64
    );
    assert_eq!(located["rolling_minute"]["verdict"], "fail");
    assert_eq!(located["verdict"], "fail");
}

#[test]
fn a_listing_between_bursts_and_shutdown_work_leave_a_clear_pass() {
    // All cuts except 80 see an idle listing. Its 140 ms lie between
    // cuts 79 and 81. Another 60 ms came after the last cut.
    let mut samples = trial_samples();
    for reading in &mut samples {
        reading.children = Children::Reaped(if reading.end_ns > 80 * SECOND {
            140_000_000
        } else {
            0
        });
    }
    samples[80].children = Children::Pending;

    let result = trial(&samples, 6_800_000_000);

    assert_eq!(result["verdict"], "pass");
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["other_children_ns"],
        1
    );
    assert_eq!(
        result["rolling_minute"]["lower"]["combined_ns"],
        1_339_999_999
    );
    // The live processes' 1.2 s at full speed, and the 60 ms at the fastest clock.
    assert_eq!(
        result["shutdown_upper_cycles"],
        5_256_000_000_u64 + 276_480_005
    );
}

#[test]
fn the_live_listing_can_prove_failure_without_certifying_a_pass() {
    // At 68 seconds the child has already used at least 110 ms. Its final
    // 20 ms could fall on either side of the second burst.
    let mut samples = trial_samples();
    samples[67].children = Children::Reaped(0);
    samples[68].children = Children::Live {
        pid: LISTING,
        reaped: 0,
        listed: 110_000_000,
        resting: false,
    };
    samples[98].children = Children::Reaped(130_000_000);

    let result = trial(&samples, 6_730_000_000);

    assert_eq!(
        result["bursts"][0]["arrival"]["lower"]["other_children_ns"],
        109_999_999
    );
    assert_eq!(result["bursts"][0]["verdict"], "fail");
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["other_children_ns"],
        130_000_001
    );
    assert_eq!(
        result["bursts"][1]["arrival"]["upper"]["other_children_ns"],
        20_000_001
    );
}

#[test]
fn a_listing_seen_asleep_on_both_sides_of_a_burst_leaves_it_a_pass() {
    // The listing used 390 ms well before the burst and 70 ms well after the next one. Only
    // the rounding of the two equal readings around each burst could still fall inside it.
    let samples = listing_across(60..=110, 460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    assert_eq!(trial(&samples, lifetime)["verdict"], "inconclusive");
    let listings: Vec<_> = (60..110)
        .map(|tick| listing_read(tick, LISTING, 39))
        .collect();

    let result = trial_of(&samples, lifetime, 0, &listings).unwrap();

    assert_eq!(result["verdict"], "pass");
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["other_children_ns"],
        10_000_001
    );
    assert_eq!(
        result["bursts"][0]["arrival"]["lower"]["other_children_ns"],
        0
    );
    assert_eq!(
        result["listings"],
        serde_json::json!([{
            "pid": LISTING, "from_ns": 60 * SECOND, "to_ns": 110 * SECOND, "reads": 50,
            "last_read_ns": [109 * SECOND + SECOND / 3, 109 * SECOND + SECOND / 3 + 5_000_000],
            "last_cpu_ns": [385_000_000, 395_000_000], "final_ns": 460_000_000,
        }])
    );
}

#[test]
fn a_listing_at_rest_through_a_burst_adds_nothing_to_it() {
    // Goal: the listing sleeps for most of a minute, so a burst then is charged none of its CPU.
    // Method: no reading but the cuts themselves bounds the listing here.
    let mut samples = listing_across_two_bursts(460_000_000);
    rest(&mut samples[66..=68], 0);

    assert_eq!(first_burst_children(&samples), 0);
}

#[test]
fn a_listing_may_still_be_finishing_at_the_first_cut_that_finds_it_at_rest() {
    let mut samples = listing_across_two_bursts(460_000_000);
    rest(&mut samples[67..=68], 0);

    assert_eq!(first_burst_children(&samples), 460_000_001);
}

#[test]
fn a_listing_may_wake_after_the_last_cut_that_finds_it_at_rest() {
    let mut samples = listing_across_two_bursts(460_000_000);
    rest(&mut samples[66..=67], 0);

    assert_eq!(first_burst_children(&samples), 460_000_001);
}

#[test]
fn a_listing_that_worked_between_two_rests_keeps_its_cpu() {
    let mut samples = listing_across_two_bursts(460_000_000);
    rest(&mut samples[60..=67], 0);
    rest(&mut samples[68..=100], 60_000_000);

    assert_eq!(first_burst_children(&samples), 460_000_001);
}

#[test]
fn a_listing_that_worked_through_a_burst_fails_it() {
    // It used 120 ms between a reading at the first cut and one just before the second. The
    // rounding leaves 110 ms certain, on top of the 20 ms of the other two processes.
    let samples = listing_across_two_bursts(460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    let mut at_cut = listing_read(67, LISTING, 33);
    at_cut.start = 67 * SECOND;
    at_cut.end = 67 * SECOND;

    let result = trial_of(
        &samples,
        lifetime,
        0,
        &[at_cut, listing_read(67, LISTING, 45)],
    )
    .unwrap();

    let burst = &result["bursts"][0];
    assert_eq!(burst["arrival"]["lower"]["other_children_ns"], 109_999_999);
    assert_eq!(burst["verdict"], "fail");
}

#[test]
fn a_reading_across_a_cut_belongs_to_neither_side_of_it() {
    // The second reading began before the burst's last cut and ended after it. The 60 ms it
    // adds could have come later, and the listing could have used all 460 ms by that cut.
    let samples = listing_across_two_bursts(460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    let mut across = listing_read(67, LISTING, 45);
    across.start = 68 * SECOND - 1_000;
    across.end = 68 * SECOND + 1_000;

    let result = trial_of(
        &samples,
        lifetime,
        0,
        &[listing_read(66, LISTING, 39), across],
    )
    .unwrap();

    let burst = &result["bursts"][0];
    assert_eq!(burst["arrival"]["lower"]["other_children_ns"], 0);
    assert_eq!(burst["arrival"]["upper"]["other_children_ns"], 75_000_001);
}

#[test]
fn a_reading_above_the_lifetime_invalidates_a_listing_nobody_reaped() {
    // No later cut settles the listing, so only the lifetime total can refuse the reading.
    let samples = listing_across(60..=330, 0);
    let lifetime = 6_600_000_000 + REAPED + 380_000_000;

    let result = trial_of(&samples, lifetime, 0, &[listing_read(80, LISTING, 39)]);

    assert!(result.is_err());
}

#[test]
fn a_reading_of_another_child_bounds_nothing() {
    // The pid belongs to no listing the recorder named at its cuts.
    let samples = listing_across_two_bursts(460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    let listings: Vec<_> = (60..100).map(|tick| listing_read(tick, 43, 39)).collect();

    let result = trial_of(&samples, lifetime, 0, &listings).unwrap();

    assert_eq!(result["bursts"][0]["verdict"], "inconclusive");
    assert_eq!(result["listings"][0]["reads"], 0);
}

#[test]
fn a_reading_the_recorder_reaped_beside_bounds_nothing() {
    // The first reading falls between an idle cut and the listing's first. The last falls
    // between its last cut and the idle one. The total reaped can change beside either.
    let samples = listing_across_two_bursts(460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    let listings = [
        listing_read(59, LISTING, 39),
        listing_read(100, LISTING, 39),
    ];

    let result = trial_of(&samples, lifetime, 0, &listings).unwrap();

    assert_eq!(result["listings"][0]["reads"], 0);
}

#[test]
fn a_reading_above_the_listings_final_cpu_invalidates_the_trial() {
    // The wait gave 380 ms, and an earlier reading at least 385 ms.
    let samples = listing_across_two_bursts(380_000_000);
    let lifetime = 6_600_000_000 + REAPED + 380_000_000;

    let result = trial_of(&samples, lifetime, 0, &[listing_read(80, LISTING, 39)]);

    assert!(result.is_err());
}

#[test]
fn a_reading_below_cpu_already_seen_invalidates_the_trial() {
    let samples = listing_across_two_bursts(460_000_000);
    let lifetime = 6_600_000_000 + REAPED + 460_000_000;
    let listings = [listing_read(80, LISTING, 39), listing_read(81, LISTING, 37)];

    let result = trial_of(&samples, lifetime, 0, &listings);

    assert!(result.is_err());
}

#[test]
fn the_worst_minute_can_end_just_after_a_reading_between_polls() {
    // The recorder's extra 100 ms came between 20 and 21 s, and the listing's 100 ms after a
    // reading began in second 80, which took until second 81. A minute ending on a poll, or
    // where that reading ended, cannot hold both. The wait bounds the listing at 110 ms.
    let mut samples = listing_across_two_bursts(110_000_000);
    for reading in &mut samples[21..] {
        reading.recorder_ns += 100_000_000;
    }
    let lifetime = 6_700_000_000 + REAPED + 110_000_000;
    let mut slow = listing_read(80, LISTING, 1);
    slow.end = 81 * SECOND + 1;

    let result = trial_of(
        &samples,
        lifetime,
        0,
        &[slow, listing_read(81, LISTING, 11)],
    )
    .unwrap();

    let worst = &result["rolling_minute"]["upper"];
    assert_eq!(worst["to_ns"], 80 * SECOND + SECOND / 3 + 1);
    assert_eq!(worst["other_children_ns"], 110_000_001);
    assert_eq!(worst["combined_ns"], 1_430_000_001);
}

#[test]
fn each_listing_reports_the_cpu_its_own_wait_added() {
    // The second listing starts in the tick that reaps the first, under the same pid. Another
    // child is reaped long after both.
    let mut samples = listing_across_two_bursts(700_000_000);
    for reading in &mut samples[81..=100] {
        reading.children = Children::Live {
            pid: LISTING,
            reaped: REAPED + 400_000_000,
            listed: 0,
            resting: false,
        };
    }
    for reading in &mut samples[200..] {
        reading.children = Children::Reaped(REAPED + 701_000_000);
    }
    let lifetime = 6_600_000_000 + REAPED + 701_000_000;
    let listings = [
        listing_read(70, LISTING, 35),
        listing_read(80, LISTING, 40),
        listing_read(90, LISTING, 25),
    ];

    let result = trial_of(&samples, lifetime, 0, &listings).unwrap();

    let rows = result["listings"].as_array().unwrap();
    let summary = rows.iter().map(|row| {
        let [reads, last, used] = ["reads", "last_cpu_ns", "final_ns"].map(|key| row[key].clone());
        serde_json::json!([reads, last, used])
    });
    assert_eq!(
        summary.collect::<Vec<_>>(),
        [
            serde_json::json!([1, [345_000_000, 355_000_000], 400_000_000]),
            serde_json::json!([1, [245_000_000, 255_000_000], 300_000_000]),
        ]
    );
}

#[test]
fn the_worst_certain_minute_can_end_where_a_reading_ended() {
    // The listing used 400 ms between a reading at 20.5 s and one at 80.3 s. By 21 s it could have
    // used it all, so no minute ending on a poll is certain of any of it.
    let samples = listing_across(10..=100, 500_000_000);
    let lifetime = 6_600_000_000 + REAPED + 500_000_000;
    let mut early = listing_read(20, LISTING, 10);
    early.start += SECOND / 6;
    early.end += SECOND / 6;

    let result = trial_of(
        &samples,
        lifetime,
        0,
        &[early, listing_read(80, LISTING, 50)],
    )
    .unwrap();

    let worst = &result["rolling_minute"]["lower"];
    assert_eq!(worst["to_ns"], 80 * SECOND + SECOND / 3 + 5_000_000);
    assert_eq!(worst["other_children_ns"], 389_999_999);
    assert_eq!(worst["combined_ns"], 1_569_999_999_u64);
}

#[test]
fn a_listing_straddling_a_cut_can_belong_to_either_burst() {
    // Both endpoints are inside a single interval between idle cuts.
    let mut samples = trial_samples();
    samples[66].children = Children::Reaped(1_000_000);
    samples[98].children = Children::Reaped(61_000_000);

    let result = trial(&samples, 6_661_000_000);

    let bursts = &result["bursts"];
    assert_eq!(bursts[0]["verdict"], "inconclusive");
    assert_eq!(bursts[1]["verdict"], "inconclusive");
    assert_eq!(bursts[0]["arrival"]["lower"]["other_children_ns"], 0);
    assert_eq!(
        bursts[1]["arrival"]["upper"]["other_children_ns"],
        60_000_001
    );
    assert_eq!(
        result["rolling_minute"]["upper"]["other_children_ns"],
        61_000_001
    );
    assert_eq!(bursts[2]["verdict"], "pass");
}

#[test]
fn a_child_wholly_inside_a_burst_can_prove_failure() {
    // The other two processes leave 131.4 million cycles, which take a child 100.4588 ms at the
    // slowest clock. One microsecond over that proves failure.
    let mut samples = trial_samples();
    samples[67].children = Children::Reaped(2_000_000);
    samples[68].children = Children::Reaped(102_459_800);

    let result = trial(&samples, 6_702_459_800);

    assert_eq!(result["verdict"], "fail");
    assert_eq!(
        result["bursts"][0]["arrival"]["lower"]["combined_ns"],
        120_459_799
    );
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["helper_ns"],
        10_000_000
    );
}

#[test]
fn the_child_upper_bound_can_jump_just_after_a_noninstantaneous_cut() {
    // At 61 s the child has done nothing. Just afterwards both its second
    // of work and the rise before 2 s could fall in the same minute.
    let mut samples = [
        sample(0, 0, 0),
        sample(2, SECOND, 0),
        sample(61, SECOND, SECOND),
        sample(62, SECOND, SECOND),
    ];
    samples[2].start_ns -= SECOND / 2;
    samples[2].children = Children::Reaped(0);
    samples[3].children = Children::Reaped(SECOND);
    let totals = Totals {
        lifetime_ns: 3 * SECOND,
        missing_queries: 0,
        builder: false,
        workload: Workload::Full,
        listings: &[],
    };

    let result = super::report(&at_full_speed(&samples), 0, 62 * SECOND, &[], totals).unwrap();

    let upper = &result["rolling_minute"]["upper"];
    assert_eq!(upper["to_ns"], 61 * SECOND + 1);
    assert_eq!(upper["combined_ns"], 3 * SECOND + 1);
}

#[test]
fn a_builder_invalidates_child_cuts_even_when_none_show_growth() {
    // The builder might still have been running at both ends of a burst.
    let mut samples = trial_samples();
    for reading in &mut samples {
        reading.children = Children::Reaped(0);
    }
    let totals = Totals {
        lifetime_ns: 6_700_000_000,
        missing_queries: 0,
        builder: true,
        workload: Workload::Full,
        listings: &[],
    };

    let samples = at_full_speed(&samples);
    let result = super::report(&samples, 0, 330 * SECOND, &[burst(68, 100_000)], totals).unwrap();

    assert_eq!(result["child_cuts"], 0);
    assert_eq!(result["bursts"][0]["verdict"], "inconclusive");
}

#[test]
fn a_decreasing_child_total_invalidates_the_trial() {
    // The two live counters keep growing even as the child counter reverses.
    let mut samples = trial_samples();
    samples[67].children = Children::Reaped(1_000);
    samples[68].children = Children::Reaped(0);

    assert!(report(&samples, 0, 330 * SECOND, &[], true).is_err());
}

#[test]
fn the_lifetime_must_cover_all_three_counters() {
    // One nanosecond more than the rounding allowance cannot fit.
    let mut samples = trial_samples();
    samples[68].children = Children::Reaped(2);

    assert!(report(&samples, 0, 330 * SECOND, &[], true).is_err());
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
    assert_eq!(minute["upper"]["combined_ns"], 3 * SECOND + 1);
    assert_eq!(minute["lower"]["combined_ns"], 2 * SECOND);
    assert_eq!(minute["lower"]["cycles_max"], 2 * FULL_SPEED_HZ);
    assert_eq!(minute["upper"]["cycles_min"], 0);
    assert_eq!(minute["upper"]["cycles_max"], 3 * FULL_SPEED_HZ);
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
        sample(7, 70_000_000, 0),
    ];

    let result = report(&samples, 0, 7 * SECOND, &[burst(1, 100_000)], false).unwrap();

    assert_eq!(result["verdict"], "smoke");
    assert_eq!(result["bursts"][0]["verdict"], "inconclusive");
    assert_eq!(result["bursts"][0]["arrival"]["lower"]["combined_ns"], 0);
    assert_eq!(
        result["bursts"][0]["arrival"]["upper"]["combined_ns"],
        70_000_001
    );
    assert!(result["rolling_minute"].is_null());
}

#[test]
fn bursts_use_exact_cpu_and_actual_event_counts() {
    // Cross each tier by one event. Leave one nanosecond under the first limit
    // even after allowing for the lifetime tick conversion.
    let samples = [
        sample(0, 0, 0),
        sample(1, 49_999_998, 0),
        sample(7, 49_999_998, 0),
        sample(8, 124_999_998, 0),
        sample(14, 124_999_998, 0),
        sample(15, 224_999_998, 0),
        sample(21, 224_999_998, 0),
        sample(22, 424_999_998, 0),
        sample(28, 424_999_998, 0),
    ];
    let bursts = [
        burst(1, 100_000),
        burst(8, 100_001),
        burst(15, 200_001),
        burst(22, 300_001),
    ];

    let result = report(&samples, 0, 28 * SECOND, &bursts, false).unwrap();

    assert_eq!(result["verdict"], "smoke");
    assert_eq!(result["measured_verdict"], "fail");
    let rows = &result["bursts"];
    assert_eq!(rows[0]["verdict"], "pass");
    assert_eq!(rows[0]["arrival"]["upper"]["cpu_ppm"], 50_000);
    assert_eq!(rows[1]["verdict"], "fail");
    assert_eq!(rows[2]["verdict"], "fail");
    assert!(rows[3]["limit_ppm"].is_null());
}

/// The verdicts of the first burst, which arrives just before cut 68, and of its seconds, where
/// the one that ends at `cut` costs 60 ms and the others 20 ms.
fn first_burst_verdicts(cut: usize) -> Vec<String> {
    let mut samples = trial_samples();
    for reading in &mut samples[cut..] {
        reading.recorder_ns += 40_000_000;
    }

    let result = trial(&samples, 6_640_000_000);

    let burst = &result["bursts"][0];
    assert_eq!(result["verdict"], burst["verdict"]);
    [burst, &burst["arrival"]]
        .into_iter()
        .chain(burst["saving"].as_array().unwrap())
        .map(|judged| judged["verdict"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_burst_fails_by_the_cost_of_the_next_second() {
    // Goal: a burst whose sample costs too much to save is not passed by its own cheap second.
    // Method: make the second after the first burst's the only dear one.
    assert_eq!(
        first_burst_verdicts(69),
        [
            "fail", "pass", "fail", "pass", "pass", "pass", "pass", "pass"
        ]
    );
}

#[test]
fn a_burst_fails_by_the_cost_of_the_last_second_it_is_saved_in() {
    // Goal: the pages of a burst count against it to the last of the five ticks they are saved at.
    // Method: make the sixth second after the first burst's the only dear one.
    assert_eq!(
        first_burst_verdicts(74),
        [
            "fail", "pass", "pass", "pass", "pass", "pass", "pass", "fail"
        ]
    );
}

#[test]
fn a_burst_passes_whatever_the_second_before_it_costs() {
    // Goal: a burst answers for no work done before it.
    // Method: make the second before the first burst's the only dear one.
    assert_eq!(first_burst_verdicts(67), ["pass"; 8]);
}

#[test]
fn a_burst_passes_whatever_the_second_after_its_save_costs() {
    // Goal: a burst answers for no work done once it is saved.
    // Method: make the seventh second after the first burst's the only dear one.
    assert_eq!(first_burst_verdicts(75), ["pass"; 8]);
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
            children: Children::Pending,
            cycles: 0,
        })
        .collect();
    let bursts = super::TARGETS;
    let intervals: Vec<_> = (236..242)
        .zip(bursts)
        .map(|(second, events)| burst(second, events))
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
    excess[2].events += 1;
    assert_eq!(run(301, &excess)["verdict"], "inconclusive");
}

#[test]
fn a_short_trial_with_a_complete_recovery_minute_stays_inconclusive() {
    // The full injection sequence and recovery fit without five minutes of observations.
    let samples = [sample(0, 0, 0), sample(299, 2_000, 1_000)];
    let intervals: Vec<_> = (1..=6)
        .zip(super::TARGETS)
        .map(|(second, events)| burst(second, events))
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
        let lifetime = startup + 2_400_000_000 + shutdown;
        edges(&samples, lifetime, builder, initial)["verdict"].clone()
    };

    assert_eq!(check(0, 0, false, "pass"), "pass");
    assert_eq!(check(1_800_000_000, 0, false, "pass"), "inconclusive");
    assert_eq!(check(0, 1_799_999_999, false, "pass"), "inconclusive");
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
    let result = edges(&samples, 3_000_200_000, false, "pass");
    assert_eq!(result["startup_upper_cycles"], 13_139_562_000_u64 + 921_605);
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
    let result = edges(&samples, 3_010_000_000, false, "pass");
    assert_eq!(result["shutdown_upper_cycles"], 13_183_800_000_u64 + 5);
    assert_eq!(result["verdict"], "inconclusive");
}
