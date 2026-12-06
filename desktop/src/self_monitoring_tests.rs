use super::{
    axis, cards, chart_window, charts, minute_rows, nearest, report_rows, run_range, run_status,
    seal_rows, sources,
};
use crate::chart_axes::TimeWindow;
use crate::self_reports::{MinuteReport, Seal, SealTotals, SelfReports, TickReport};

const WINDOW: TimeWindow = TimeWindow {
    first: 1_000,
    span: 900,
};

fn tick(second: u64) -> TickReport {
    TickReport {
        tick_first: 1,
        tick_last: 10,
        second,
        collector_cpu_percent: 1.42,
        collector_milliwatts: 17.16,
        late_average_ms: 3.2,
        late_maximum_ms: 9.0,
        slips: 1,
        sources: vec![
            ("processes".into(), 4.63),
            ("ioreport".into(), 6.23),
            ("smc".into(), 0.13),
        ],
        processes_observed: 1_069,
        processes_refused: 354,
        processes_gone: 0,
        event_drops: 0,
    }
}

fn minute(second: u64) -> MinuteReport {
    MinuteReport {
        second,
        elapsed_ns: 60_000_000_000,
        collector_cpu_ns: 852_000_000,
        persister_cpu_ns: 148_200_000,
        collector_cpu_complete: true,
        persister_cpu_complete: true,
        combined_percent: Some(1.666),
        recorder_cpu_ns: None,
        recorder_footprint_bytes: None,
        recorder_footprint_bytes_max: None,
        collector_footprint_bytes: None,
        collector_footprint_bytes_max: None,
        collector_sampled_footprint_bytes_max: None,
        persister_sampled_footprint_bytes_max: None,
        acquisition_footprint_bytes: None,
        footprint_bytes: Some(10_863_247),
        footprint_bytes_max: None,
    }
}

fn started() -> SelfReports {
    let mut reports = SelfReports::default();
    reports.begin(1_000);
    reports
}

fn readings(reports: &SelfReports, inspected: Option<u64>) -> Vec<Vec<String>> {
    charts(reports, WINDOW, inspected)
        .iter()
        .map(|chart| {
            chart
                .legend
                .iter()
                .map(|legend| legend.reading.clone())
                .collect()
        })
        .collect()
}

#[test]
fn cards_show_the_last_minute_and_the_run_totals() {
    // Goal: the cards read the newest minute, every report's slips and the seal totals.
    // Method: fill a started run with two reports, a minute and seal totals.
    let mut reports = started();
    reports.ticks.extend([tick(1_010), tick(1_020)]);
    reports.minutes.push_back(minute(1_060));
    reports.seal_totals = SealTotals {
        windows: 6,
        partial: 1,
        publications_lost: 0,
        events_lost: 2,
    };

    let shown_cards = cards(&reports);
    let shown: Vec<_> = shown_cards
        .iter()
        .map(|card| (card.label.as_str(), card.reading.clone(), card.note.clone()))
        .collect();

    assert_eq!(
        shown,
        [
            (
                "Recording CPU",
                "1.67%".to_owned(),
                "Last complete minute · 5% of one core budget".to_owned()
            ),
            (
                "Scheduled tick slips",
                "2".to_owned(),
                "Across the 2 ten-second reports".to_owned()
            ),
            (
                "Sealed windows",
                "6".to_owned(),
                "5 full windows + 1 partial window".to_owned()
            ),
            (
                "Lost publications / events",
                "0 / 2".to_owned(),
                "Reported by seals; unknown-extent flag not captured".to_owned()
            ),
        ]
    );
}

#[test]
fn recording_cpu_waits_for_a_complete_minute() {
    // Goal: the budget card never shows a cost before a whole minute has been measured.
    // Method: read the cards of a started run that has reports but no minute.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));

    let recording = &cards(&reports)[0];

    assert_eq!(
        (recording.reading.as_str(), recording.note.as_str()),
        ("Unavailable", "No complete minute yet")
    );
}

#[test]
fn cards_say_not_captured_without_a_collector_this_app_started() {
    // Goal: an app that only reads a recording shows no made-up collection cost.
    // Method: read the cards of reports no run began.
    let shown: Vec<_> = cards(&SelfReports::default())
        .into_iter()
        .map(|card| (card.reading, card.note))
        .collect();

    assert_eq!(
        shown,
        vec![
            (
                "Not captured".to_owned(),
                "Collector not started by this app".to_owned()
            );
            4
        ]
    );
}

#[test]
fn legends_read_the_inspected_report_as_the_prototype_writes_them() {
    // Goal: each legend reads its value at the inspected second, in the chart's unit.
    // Method: inspect the second that holds both a report and a minute.
    let mut reports = started();
    reports.ticks.push_back(tick(1_060));
    reports.minutes.push_back(minute(1_060));

    let shown = readings(&reports, Some(1_060));

    assert_eq!(
        shown,
        [
            vec!["Unavailable", "1.42 %", "0.25 %", "1.67 %"],
            vec!["1.42 %"],
            vec!["3.2 ms", "9.0 ms"],
            vec![
                "Unavailable",
                "Unavailable",
                "Unavailable",
                "10.36 MiB",
                "Unavailable"
            ],
            vec!["1,069 processes", "354 processes", "0 processes"],
            vec!["1 count", "0 count"],
        ]
    );
}

#[test]
fn a_chart_with_no_report_at_the_inspected_second_says_so() {
    // Goal: a minute chart never borrows a reading from another minute.
    // Method: inspect a report whose second closes no minute.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));
    reports.minutes.push_back(minute(1_060));

    let shown = readings(&reports, Some(1_010));

    assert_eq!(
        shown[0],
        ["No report", "No report", "No report", "No report"]
    );
}

#[test]
fn axes_split_the_scale_in_quarters_as_the_prototype_does() {
    // Goal: the budget chart's fixed scale and a count chart's whole scale label as drawn.
    // Method: read the axis of the budget chart and the process chart of one report.
    let mut reports = started();
    reports.ticks.push_back(TickReport {
        processes_observed: 1_084,
        ..tick(1_010)
    });

    let charts = charts(&reports, WINDOW, None);

    assert_eq!(
        axis(&charts[0])
            .into_iter()
            .map(|(_, label)| label)
            .collect::<Vec<_>>(),
        ["0", "1.4", "2.8", "4.1", "5.5"]
    );
    assert_eq!(
        axis(&charts[4])
            .into_iter()
            .map(|(_, label)| label)
            .collect::<Vec<_>>(),
        ["0", "312", "624", "936", "1,248"]
    );
}

#[test]
fn the_budget_line_stands_at_five_percent_of_the_budget_chart() {
    // Goal: the budget line marks 5% on the budget chart and on no other chart.
    // Method: read where each chart puts its budget line.
    let budgets: Vec<_> = charts(&started(), WINDOW, None)
        .iter()
        .map(|chart| chart.budget)
        .collect();

    assert_eq!(budgets, [Some(5.0 / 5.5), None, None, None, None, None]);
}

#[test]
fn the_pointer_inspects_the_nearest_report() {
    // Goal: hovering between reports picks the closer one.
    // Method: ask for the report nearest a second just past the middle of two reports.
    let mut reports = started();
    reports.ticks.extend([tick(1_010), tick(1_020)]);

    assert_eq!(nearest(&reports, 1_016), Some(1_020));
}

#[test]
fn sources_run_from_the_costliest_and_carry_the_prototype_names() {
    // Goal: the source bars read largest first, naming IOReport and SMC as the prototype does.
    // Method: sort the sources of one report.
    let shown = sources(&tick(1_010));

    assert_eq!(
        shown,
        [
            ("IOReport".to_owned(), 6.23),
            ("processes".to_owned(), 4.63),
            ("SMC".to_owned(), 0.13)
        ]
    );
}

#[test]
fn a_seal_shorter_than_a_minute_is_marked_partial() {
    // Goal: the seal table writes each window as the prototype does, partial ones marked.
    // Method: format a full seal and the short final one.
    let mut reports = started();
    let seal = Seal {
        window: 4,
        publication_first: 241,
        publication_end: 301,
        publications_lost: 0,
        events_lost: 0,
        sealing_ns: 147_200_000,
        staged_bytes: 12_694_061,
    };
    reports.seals.extend([
        seal.clone(),
        Seal {
            window: 5,
            publication_first: 301,
            publication_end: 302,
            ..seal
        },
    ]);

    let rows = seal_rows(&reports);

    assert_eq!(rows[0], ["4", "241…301", "147.2 ms", "12.11 MiB", "0", "0"]);
    assert_eq!(rows[1][0], "5 · partial");
}

#[test]
fn the_report_table_keeps_each_measure_in_its_digits() {
    // Goal: a report row reads as the prototype's captured report table does.
    // Method: format one report and compare every cell after its clock.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));

    let row = &report_rows(&reports)[0];

    assert_eq!(
        row[1..],
        [
            "1.42%", "17.16 mW", "3.2 ms", "9.0 ms", "1", "1069", "354", "0", "0"
        ]
    );
}

#[test]
fn a_table_row_ends_at_the_elapsed_time_of_its_report() {
    // Goal: a report and a minute end at the run's elapsed time, as the prototype's tables write
    // them. Method: format one of each, started at second 1,000, and read the first cell.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));
    reports.minutes.push_back(minute(1_060));

    assert_eq!(report_rows(&reports)[0][0], "0:10");
    assert_eq!(minute_rows(&reports)[0][0], "1:00");
}

#[test]
fn the_minute_table_splits_the_budget_between_collector_and_persister() {
    // Goal: a minute row reads each share of one core to three digits.
    // Method: format one minute and compare every cell after its clock.
    let mut reports = started();
    reports.minutes.push_back(minute(1_060));

    let row = &minute_rows(&reports)[0];

    assert_eq!(
        row[1..],
        [
            "Unavailable",
            "1.420%",
            "0.247%",
            "1.666%",
            "Unavailable",
            "Unavailable",
            "Unavailable",
            "Unavailable",
            "Unavailable",
            "10.36 MiB",
            "Unavailable",
            "Unavailable",
            "Unavailable"
        ]
    );
}

#[test]
fn missing_final_footprints_keep_sampled_maxima_separate_from_lifetime_maxima() {
    // Goal: a refused final sample cannot make a sampled lower bound a lifetime maximum.
    // Method: render real recorder framing with unavailable final peaks and known samples.
    let mut reports = started();
    reports.standard(
        "recording minute elapsed_ns=60000000000 recorder_cpu_ns=30000000 \
         collector_cpu_ns=600000000 persister_cpu_ns=900000000 combined_percent=2.55",
        1_060,
    );
    reports.standard(
        "recording cumulative recorder_cpu_ns=30000000 recorder_footprint_bytes=1048576 \
         recorder_footprint_bytes_max=2097152 collector_footprint_bytes=0 \
         collector_footprint_bytes_max=unavailable current_footprint_bytes=0 \
         lifetime_footprint_bytes_max=unavailable collector_sampled_footprint_bytes_max=4194304 \
         persister_sampled_footprint_bytes_max=8388608",
        1_060,
    );
    let rows = minute_rows(&reports);
    let reading = |heading| {
        let column = super::MINUTE_HEADINGS
            .iter()
            .position(|name| *name == heading)
            .unwrap();
        rows[0][column].as_str()
    };

    assert_eq!(reading("Collector lifetime maximum"), "Unavailable");
    assert_eq!(reading("Persister lifetime maximum"), "Unavailable");
    assert_eq!(reading("Collector footprint"), "0.00 MiB");
    assert_eq!(reading("Persister footprint"), "0.00 MiB");
    assert_eq!(reading("Collector sampled maximum"), "4.00 MiB");
    assert_eq!(reading("Persister sampled maximum"), "8.00 MiB");
}

#[test]
fn incomplete_worker_cpu_stays_unavailable_until_a_complete_interval_arrives() {
    // Goal: an adopted exit cannot display a partial CPU count as the full interval's share.
    // Method: render an incomplete minute, then a complete one with cumulative loss retained.
    let mut reports = started();
    for (second, collector_complete, combined) in
        [(1_060, "false", "unavailable"), (1_120, "true", "2.55")]
    {
        reports.standard(
            &format!(
                "recording minute elapsed_ns=60000000000 recorder_cpu_ns=30000000 \
                 collector_cpu_ns=600000000 persister_cpu_ns=900000000 \
                 collector_cpu_complete={collector_complete} persister_cpu_complete=true \
                 combined_percent={combined}"
            ),
            second,
        );
        reports.standard(
            "recording cumulative recorder_cpu_ns=30000000 collector_cpu_complete=false \
             persister_cpu_complete=true",
            second,
        );
    }
    let rows = minute_rows(&reports);

    assert_eq!(rows[0][2], "Unavailable");
    assert_eq!(rows[0][3], "1.500%");
    assert_eq!(rows[0][4], "Unavailable");
    assert_eq!(rows[1][2], "1.000%");
    assert_eq!(rows[1][3], "1.500%");
    assert_eq!(rows[1][4], "2.550%");
}

#[test]
fn a_single_report_and_window_read_in_the_singular() {
    // Goal: a count of one reads as one thing, not as several.
    // Method: read the notes of a run with one report and one full sealed window.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));
    reports.seal_totals.windows = 1;

    let notes: Vec<_> = cards(&reports).into_iter().map(|card| card.note).collect();

    assert_eq!(
        notes[1..3],
        [
            "Across the 1 ten-second report",
            "1 full window + 0 partial windows"
        ]
    );
}

#[test]
fn the_run_status_says_the_reports_come_from_the_collector_this_app_started() {
    // Goal: the Self page does not call its reports a saved run with no live connection, since
    // the app reads them from the collector it started while that runs. Method: build the
    // status line of a run 74 seconds old and look for the stale wording.
    let status = run_status("1:14");

    assert!(!status.contains("Saved"), "{status}");
    assert!(!status.contains("No live connection"), "{status}");
    assert_eq!(
        status,
        "Flightdeck diagnostic run · 1:14 elapsed · 10-second reports from the collector this \
         app started."
    );
}

#[test]
fn a_self_chart_says_what_its_points_stand_for_and_names_no_table_it_lacks() {
    // Goal: a chart of reports draws means as every line chart does and has no Data table, so its
    // help says the one and not the other.
    // Method: the charts of one report.
    let mut reports = started();
    reports.ticks.push_back(tick(1_010));

    let charts = charts(&reports, WINDOW, None);

    let help = charts[0].panel.help.as_ref().unwrap();
    assert!(help.contains("one point at their mean"), "{help}");
    assert!(!help.contains("Data table"), "{help}");
}

#[test]
fn the_charts_span_the_run_while_it_is_shorter_than_the_reports_kept() {
    // Goal: a run younger than the fifteen minutes of reports the app keeps draws on an axis from
    // its start. Method: the window of a run started 300 seconds ago.
    assert_eq!(
        chart_window(Some(1_000), 1_300),
        TimeWindow {
            first: 1_000,
            span: 300,
        }
    );
}

#[test]
fn the_charts_span_the_newest_reports_kept_once_the_run_outlasts_them() {
    // Goal: a run of hours draws its reports across the whole plot, since the app keeps only
    // fifteen minutes of them and a run-long axis would leave all of them in its last pixels.
    // Method: the window of a run started ten hours ago.
    assert_eq!(
        chart_window(Some(1_000), 37_000),
        TimeWindow {
            first: 36_100,
            span: 900,
        }
    );
}

#[test]
fn a_new_run_spans_ten_seconds_so_its_first_report_has_a_place() {
    // Goal: the first report of a run, or of a run whose start is unknown, falls inside the axis.
    // Method: the window of a run started three seconds ago, and of one with no start.
    assert_eq!(
        chart_window(Some(1_000), 1_003),
        TimeWindow {
            first: 1_000,
            span: 10,
        }
    );
    assert_eq!(
        chart_window(None, 1_003),
        TimeWindow {
            first: 1_003,
            span: 10,
        }
    );
}

#[test]
fn a_window_late_in_a_run_reads_in_the_run_s_own_time() {
    // Goal: the range above the charts names the seconds of the run they show, so a run of hours
    // does not read as if the charts began at its start. Method: the range of the newest fifteen
    // minutes of a ten-hour run.
    let window = TimeWindow {
        first: 36_100,
        span: 900,
    };

    assert_eq!(run_range(1_000, window), "585:00–600:00");
}

#[test]
fn the_reports_of_a_long_run_spread_across_the_plot() {
    // Goal: the reports the app keeps of a run of hours fill the chart, the oldest at its left
    // edge. Method: chart the ninety ten-second reports of the newest fifteen minutes of a
    // ten-hour run and read where its oldest and newest reports sit across the plot.
    let mut reports = started();
    for second in (36_110..=37_000).step_by(10) {
        reports.ticks.push_back(tick(second));
    }

    let charts = charts(&reports, chart_window(Some(1_000), 37_000), None);

    let collector = &charts[1].panel;
    assert_eq!(collector.id, "self-collector");
    let positions = collector.positions.as_ref().unwrap();
    assert_eq!(positions.len(), 90);
    assert_eq!(positions.first().copied(), Some(10.0 / 900.0));
    assert_eq!(positions.last().copied(), Some(1.0));
}
