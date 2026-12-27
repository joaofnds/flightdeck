use super::*;
use crate::summary::{Name, Named, Reading, measure_named};

/// Goal: the changes kept of a counter add up to within a step of its own, whatever each second
/// moved, and one that moved never reads as still. Method: walk totals by changes under, at and
/// over a step from a fixed seed, and compare the sums after every change.
#[test]
fn changes_in_steps_add_up_to_the_counters_own() {
    for step in [1, 7, TIME_STEP_NS, INSTRUCTIONS_STEP] {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let (mut total, mut kept_sum, mut some) = (12_345_678_i64, 0_i64, 0_i64);
        let start = total;
        for _ in 0..10_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let change = i64::try_from((state >> 33) % 5).unwrap() * step / 2;
            let kept = change_kept(change, total % step, step);
            total += change;
            assert_eq!(kept == 0, change == 0);
            if kept % step == 0 {
                kept_sum += kept;
            } else {
                assert_eq!(kept, SOME);
                some += 1;
            }
            assert!((total - start - kept_sum).abs() < step);
        }
        assert_eq!(some == 0, step == 1);
    }
}

/// Goal: a change past what an `i64` holds once the remainder is added stops nothing. Method:
/// keep the largest change over the largest remainder.
#[test]
fn the_largest_change_is_kept_in_steps() {
    let kept = change_kept(i64::MAX, TIME_STEP_NS - 1, TIME_STEP_NS);
    assert_eq!(kept % TIME_STEP_NS, 0);
    assert!(i64::MAX - kept < TIME_STEP_NS);
}

/// Goal: memory in use never reads as none, and a gauge stays within half a step of what was
/// read. Method: round values around the halves and the ends.
#[test]
fn a_gauge_in_use_is_at_least_one_step() {
    let step = MEMORY_STEP_BYTES;
    for (value, kept) in [
        (0, 0),
        (1, step),
        (step / 2 - 1, step),
        (step, step),
        (step + step / 2 - 1, step),
        (step + step / 2, 2 * step),
        (i64::MAX, i64::MAX / step * step),
    ] {
        assert_eq!(gauge_kept(value, step), kept, "{value} bytes");
    }
    assert_eq!(gauge_kept(3, 1), 3);
}

/// Goal: a sum of members kept in steps is in steps itself, and one that only moved within them
/// still says so. Method: sum members that moved by steps, by `SOME`, both and neither.
#[test]
fn a_sum_leaves_out_what_its_members_moved_within_a_step() {
    for (sum, kept) in [
        (0, 0),
        (3 * SOME, SOME),
        (2 * TIME_STEP_NS, 2 * TIME_STEP_NS),
        (2 * TIME_STEP_NS + 5 * SOME, 2 * TIME_STEP_NS),
    ] {
        assert_eq!(sum_kept(sum, TIME_STEP_NS), kept);
    }
}

/// Goal: a temperature keeps the tenth a page shows, rounding it again changes nothing, and none
/// becomes the zero of a sensor that gave nothing. Method: round readings the sensors gave and one
/// under half a tenth.
#[test]
fn a_temperature_keeps_its_tenth() {
    for (celsius, kept) in [(41.237_5_f32, 41.2_f32), (0.04, 0.1), (99.96, 100.0)] {
        assert_eq!(celsius_kept(celsius).to_bits(), kept.to_bits());
        assert_eq!(celsius_kept(kept).to_bits(), kept.to_bits());
    }
}

/// Goal: an hour's means and highests lose no digit a page shows, and a zero stays one.
/// Method: keep values of every size a line reads and compare each with what comes back.
#[test]
fn a_line_s_value_keeps_a_part_in_two_million() {
    for value in [
        0.0,
        1.0,
        0.1,
        1.0 / 3.0,
        71.237_5,
        2_345.678_9,
        1.4e10,
        -3.3,
        f64::MAX,
    ] {
        let kept = line_value_kept(line_kept(value));
        assert!(
            (kept - value).abs() <= value.abs() / 2e6,
            "{value} as {kept}"
        );
        assert_eq!(line_kept(kept), line_kept(value));
        assert!(kept.is_finite());
    }
    assert_eq!(line_value_kept(line_kept(0.0)).to_bits(), 0.0_f64.to_bits());
}

/// Goal: an hour built from minutes an older version wrote holds the digits a new one's does, and
/// bytes and counts are left as they were read.
/// Method: keep a summary of odd values under CPU, a memory footprint and bytes on disk.
#[test]
fn a_summary_takes_the_steps_of_its_measure() {
    let summary = |sum: i64, value: i64| AppSummary {
        sum,
        high: Some(Named {
            reading: Reading { value, elapsed: 1 },
            name: Name {
                offset: 3,
                run: 0,
                part: 0,
                tick: 3,
            },
        }),
        ..AppSummary::default()
    };
    let measure = |name| measure_named(name).unwrap();
    for (name, read, kept) in [
        ("cpu_ns", (250_001, 99_999), (200_000, SOME)),
        ("cpu_ns", (7, 7), (SOME, SOME)),
        ("footprint_bytes", (40_000, 20_000), (32_768, 16_384)),
        ("disk_bytes", (4_097, 4_097), (4_097, 4_097)),
        ("threads", (9, 9), (9, 9)),
    ] {
        let whole = summary_kept(&summary(read.0, read.1), measure(name));
        assert_eq!(whole, summary(kept.0, kept.1), "{name}");
    }
}
