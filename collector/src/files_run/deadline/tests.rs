use super::{Duration, ReadTimes, TickRecorded, Timebase, Timing};

#[test]
fn a_late_start_with_no_skipped_slot_stays_silent() {
    // Goal: routine wake-up jitter costs no queue space.
    // Method: finish the first tick before the second falls due.
    let recorded = TickRecorded {
        tick: 1,
        following: 2,
    };

    Timing::start(|| 100)
        .report(
            Timebase::read().unwrap(),
            1,
            &recorded,
            Duration::from_millis(10),
            &ReadTimes::default(),
            |_| panic!("no deadline missed"),
        )
        .unwrap();
}

#[test]
fn a_first_tick_overrun_reports_the_write_and_submission_separately() {
    // Goal: even a warm-up tick that misses the very next slot identifies both writes.
    // Method: supply distinct elapsed times in clock ticks, including a wait inside the sweep.
    let timebase = Timebase::read().unwrap();
    let recorded = TickRecorded {
        tick: 1,
        following: 3,
    };
    let timing = Timing {
        end: 400,
        read_end: 200,
        fill_start: 210,
        fill_end: 230,
        append_start: 260,
        append_end: 300,
        submit: Some(50),
        ..Timing::start(|| 100)
    };
    let read = ReadTimes {
        sweep: 90,
        tracker_wait: 80,
        timer_late: Some(5),
        poll_wait: 7,
        ..ReadTimes::default()
    };
    let mut report = String::new();

    timing
        .report(timebase, 1, &recorded, Duration::ZERO, &read, |line| {
            report = line.to_string();
        })
        .unwrap();

    assert!(report.contains("missed_before=0 missed_after=1 late_ns=0 "));
    assert!(report.contains(&format!(
        "timer_late_ns={} poll_wait_ns={}",
        timebase.nanoseconds(5).unwrap(),
        timebase.nanoseconds(7).unwrap()
    )));
    assert!(report.contains(&format!(
        "read_ns={} sweep_ns={}",
        timebase.nanoseconds(100).unwrap(),
        timebase.nanoseconds(90).unwrap()
    )));
    assert!(report.contains(&format!(
        "tracker_wait_ns={} prepare_ns={} fill_ns={} reporting_ns={} append_ns={} ",
        timebase.nanoseconds(80).unwrap(),
        timebase.nanoseconds(10).unwrap(),
        timebase.nanoseconds(20).unwrap(),
        timebase.nanoseconds(30).unwrap(),
        timebase.nanoseconds(40).unwrap(),
    )));
    assert!(report.ends_with(&format!(
        "after_append_ns={} submit_ns={}",
        timebase.nanoseconds(100).unwrap(),
        timebase.nanoseconds(50).unwrap()
    )));
}

#[test]
fn a_long_sleep_reports_one_gap_before_the_read_and_no_journal_submission() {
    // Goal: a sleep accounts for missed ticks even when the subsequent sample is fast.
    // Method: request tick 2 and wake in tick 3601, with no separate sample timer.
    let recorded = TickRecorded {
        tick: 3601,
        following: 3602,
    };
    let timing = Timing::start(|| 0);
    let mut report = String::new();

    timing
        .report(
            Timebase::read().unwrap(),
            2,
            &recorded,
            Duration::from_secs(3599),
            &ReadTimes::default(),
            |line| report = line.to_string(),
        )
        .unwrap();

    assert!(report.starts_with(
        "collector: missed deadline requested=2 tick=3601 following=3602 \
         missed_before=3599 missed_after=0 late_ns=3599000000000 active_ns=0 "
    ));
    assert!(report.contains("timer_late_ns=none poll_wait_ns=none"));
    assert!(report.ends_with("submit_ns=none"));
}
