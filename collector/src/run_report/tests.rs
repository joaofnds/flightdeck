use std::io;
use std::time::Duration;

use crate::clock::Timebase;
use crate::cost::{Meter, Snapshot};
use crate::tracker::Counts;

use super::*;

#[test]
fn counts_the_pids_between_the_marks_less_those_live_at_the_first_scan() {
    // Goal: the processes started are the pids between the marks, less those the first scan
    // found already live.
    // Method: count between pids 100 and 110 with two of the nine pids between them live at the
    // first scan and three outside them.
    let markers = Markers {
        first: 100,
        last: 110,
    };
    assert_eq!(
        Some(7),
        markers.processes_started(&[50, 103, 105, 110, 200], 7)
    );
}

#[test]
fn keeps_each_pid_live_at_the_first_scan_once_in_order() {
    // Goal: the first scan's listing, which comes in no set order and may hold a pid
    // twice as the tracker allows, reaches the count sorted and with each pid once.
    // Method: take a listing in decreasing order that holds one pid twice.
    let listing = vec![103, 101, 103];

    let live_at_first_scan = live_at_first_scan(listing);

    assert_eq!(vec![101, 103], live_at_first_scan);
}

#[test]
#[should_panic(expected = "the first scan's pids are listed in increasing order, each once")]
fn refuses_a_first_scan_out_of_order() {
    // Goal: the count takes the first scan's pids in increasing order.
    // Method: count with a listing in decreasing order.
    let markers = Markers {
        first: 100,
        last: 104,
    };
    let started = markers.processes_started(&[103, 101], 1_000);
    unreachable!("a listing out of order gave {started:?}");
}

#[test]
#[should_panic(expected = "the first scan's pids are listed in increasing order, each once")]
fn refuses_a_first_scan_that_lists_a_pid_twice() {
    // Goal: the count takes each of the first scan's pids once, since a pid listed
    // twice would take two pids off the processes started.
    // Method: count between marks one pid apart with that pid listed twice.
    let markers = Markers {
        first: 100,
        last: 102,
    };
    let started = markers.processes_started(&[101, 101], 1_000);
    unreachable!("a listing with a pid twice gave {started:?}");
}

#[test]
fn gives_no_count_once_the_pids_wrapped() {
    // Goal: a last mark below the first means the pids wrapped, so no count is given.
    // Method: count with the last mark's pid below the first's.
    let markers = Markers {
        first: 99_000,
        last: 300,
    };
    assert_eq!(None, markers.processes_started(&[], 1_000));
}

#[test]
fn gives_no_count_once_the_forks_counted_could_fill_a_lap_of_pids() {
    // Goal: enough forks to lap the pids could put the last mark past the first again, so
    // no count is given.
    // Method: count with as many forks as a lap of pids holds.
    let markers = Markers {
        first: 100,
        last: 110,
    };
    assert_eq!(None, markers.processes_started(&[], 100_000));
}

#[test]
fn rejects_an_increasing_marker_pair_too_close_for_the_observed_forks() {
    // A lap can end above the first PID. Ten parent notices require at least ten
    // new processes, even when notifications for one parent were coalesced.
    let markers = Markers {
        first: 100,
        last: 110,
    };
    assert_eq!(None, markers.processes_started(&[], 10));
}

#[test]
fn compares_sampled_starts_with_the_marker_estimate() {
    // Goal: compare the observed starts with the PID estimate.
    // Method: take 7 found from 10 started.
    let starts = Starts {
        estimated: Some(10),
        sampled: 7,
        dropped: 0,
    };
    assert_eq!(Some(3), starts.unexplained());
}

#[test]
fn gives_no_difference_when_the_marker_estimate_is_too_small() {
    // Goal: more found than started means the count of starts is wrong, so no difference
    // is given.
    // Method: take 11 found from 10 started.
    let starts = Starts {
        estimated: Some(10),
        sampled: 11,
        dropped: 0,
    };
    assert_eq!(None, starts.unexplained());
}

#[test]
fn reports_the_events_dropped_from_a_full_event_list_by_kind() {
    // Goal: a window's report names the starts, execs and exits a full event list dropped.
    // Method: write the counts line for a window with a drop of each kind.
    let counts = Counts {
        dropped_starts: 2,
        dropped_execs: 1,
        dropped_exits: 3,
        ..Counts::default()
    };
    let tally = Tally {
        ticks: 1,
        ..Tally::default()
    };
    let mut written = Vec::new();

    report_counts(&mut written, &tally, &counts).unwrap();

    let line = String::from_utf8(written).unwrap();
    let dropped = "; 2 starts, 1 execs and 3 exits dropped from a full event list\n";
    assert!(line.ends_with(dropped), "{line}");
}

#[test]
fn separates_known_sample_drops_from_the_marker_estimate() {
    // Goal: a start observed beyond sample capacity is still a discovery.
    // Method: of ten estimated starts, seven fit and two more were observed.
    let mut written = Vec::new();

    let starts = Starts {
        estimated: Some(10),
        sampled: 7,
        dropped: 2,
    };
    report_starts_line(&mut written, &starts, None).unwrap();

    assert_eq!(
        "  process starts in samples 7, dropped from samples 2, \
         estimated between markers 10, unexplained 1 (includes time outside tracking)\n",
        String::from_utf8(written).unwrap()
    );
}

#[test]
fn keeps_the_sample_counts_when_the_pid_estimate_is_unusable() {
    // Goal: marker uncertainty cannot erase observed counts.
    // Method: wrap the markers or let observed starts exceed their estimate.
    for estimated in [None, Some(8)] {
        let starts = Starts {
            estimated,
            sampled: 7,
            dropped: 2,
        };
        let mut written = Vec::new();

        report_starts_line(&mut written, &starts, None).unwrap();

        assert_eq!(
            "  process starts in samples 7, dropped from samples 2, marker estimate unavailable\n",
            String::from_utf8(written).unwrap()
        );
    }
}

#[test]
fn a_failed_marker_still_reports_the_observed_counts() {
    // Fail the marker after seven starts fit and another two exceeded sample capacity.
    let mut written = Vec::new();
    let end = Mark {
        snapshot: Snapshot::take(&Meter::default(), Timebase::read().unwrap()).unwrap(),
        counts: Counts {
            dropped_starts: 2,
            ..Counts::default()
        },
    };

    report_starts(
        &mut written,
        &Err(io::Error::other("no child")),
        &[],
        7,
        &end,
    )
    .unwrap();

    assert_eq!(
        "  process starts in samples 7, dropped from samples 2, marker child failed: no child\n",
        String::from_utf8(written).unwrap()
    );
}

#[test]
fn averages_the_lateness_over_the_ticks() {
    // Goal: a span's average lateness is its total lateness over its ticks.
    // Method: average 30 ms over 3 ticks, the latest of them 15 ms late.
    let tally = Tally {
        ticks: 3,
        late_total: Duration::from_millis(30),
        late_max: Duration::from_millis(15),
        ..Tally::default()
    };

    assert_eq!(Duration::from_millis(10), tally.late_average().unwrap());
}

#[test]
fn refuses_an_average_over_more_ticks_than_a_u32_holds() {
    // Goal: a span of more ticks than a u32 holds is an error, not an average over
    // u32::MAX ticks.
    // Method: average over one tick past u32::MAX.
    let tally = Tally {
        ticks: u64::from(u32::MAX) + 1,
        late_total: Duration::from_secs(1),
        ..Tally::default()
    };

    let average = tally.late_average();

    assert_eq!(io::ErrorKind::InvalidData, average.unwrap_err().kind());
}

#[test]
fn writes_none_of_a_span_whose_lateness_cannot_be_averaged() {
    // Goal: a span whose lateness cannot be averaged is an error that writes none of its
    // line, so no partial reading reaches the report.
    // Method: report a span counting one tick past u32::MAX into a buffer, between two
    // snapshots a cost can be taken over.
    let timebase = Timebase::read().unwrap();
    let meter = Meter::default();
    let start = Mark {
        snapshot: Snapshot::take(&meter, timebase).unwrap(),
        counts: Counts::default(),
    };
    let end = Mark {
        snapshot: Snapshot::take(&meter, timebase).unwrap(),
        counts: Counts::default(),
    };
    assert!(end.snapshot.cost_since(&start.snapshot).is_ok());
    let mut span = Span::begin(start, 1);
    span.tally.ticks = u64::from(u32::MAX) + 1;
    let mut written = Vec::new();

    let report = span.report(
        &mut written,
        "ticks",
        span.tally.ticks,
        &end,
        &Source::OF_FILES,
    );

    assert_eq!(io::ErrorKind::InvalidData, report.unwrap_err().kind());
    assert_eq!("", String::from_utf8(written).unwrap());
}

#[test]
fn starts_and_reaps_a_marker_child_with_nothing_allocated() {
    // Goal: a run ends by starting a marker child, which the collector's memory rule lets
    // allocate nothing after startup.
    // Method: count the allocator's calls while a marker child starts and is reaped.
    let calls = crate::allocator_count::allocator_calls_in(|| {
        marker_child().unwrap();
    });

    assert_eq!(0, calls);
}

#[test]
fn a_marker_child_gives_the_cpu_time_it_spent() {
    // Goal: a run can leave a marker child's CPU time out of what its builders spent, since the
    // marker is the run's own child too.
    // Method: start and reap a marker child, and read the CPU time it gives.
    let marker = marker_child().unwrap();

    assert!(marker.pid > 0);
    assert!(marker.cpu_ns > 0, "{} ns", marker.cpu_ns);
}

#[test]
fn a_spawn_that_gives_no_pid_is_an_error() {
    // Goal: what posix_spawn gives back is handled as an operating error, never asserted, so a
    // change in macOS ends the report rather than the process (coding-style.md, Assertions).
    // Method: take a spawn that succeeded with pid 0, one that failed, and one with a pid.
    let no_pid = marker_child_spawned(0, 0);
    let failed = marker_child_spawned(EAGAIN, 0);
    let spawned = marker_child_spawned(0, 42);

    assert_eq!(io::ErrorKind::InvalidData, no_pid.unwrap_err().kind());
    assert_eq!(Some(EAGAIN), failed.unwrap_err().raw_os_error());
    assert_eq!(42, spawned.unwrap());
}

/// The error `posix_spawn` gives where the process table is full.
const EAGAIN: i32 = 35;
