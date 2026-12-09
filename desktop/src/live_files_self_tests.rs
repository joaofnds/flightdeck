use gpui::TestAppContext;
use recording_files::lifecycle::Recording;

use super::super::{LiveDashboard, Row};
use super::hold_tests::newest_second;
use super::open_tests::open;
use super::tests::{
    MORNING, append_machine, hold_second, now_second, page_from_files, window_from_files_on,
};
use super::worker_tests::navigate;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::recording_path;

#[gpui::test]
fn a_shown_self_page_draws_what_the_recording_process_spent_from_the_files(
    cx: &mut TestAppContext,
) {
    // Goal: in a test build given `--files`, the Self page draws the recording process's CPU and
    // footprint from the files, as every other page draws its readings (TASK-224 AC #11).
    // Method: append two seconds ending a second ago, the newest after 20 ms of the recording
    // process's CPU time at a 64 MiB footprint, open Self over a reader of no recording, tick it,
    // and read each chart's line.
    let recording = recording_path("files-chart-self");
    let spent = |cpu_ns, footprint_mebibytes: i64| {
        [
            ("recording_cpu_ns", cpu_ns),
            ("recording_footprint_bytes", footprint_mebibytes << 20),
        ]
    };
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [spent(10_000_000, 48), spent(20_000_000, 64)],
    );
    let page = page_from_files(cx, "self", recording);

    page.update(cx, LiveDashboard::tick);

    let charts = page.read_with(cx, |page, _| {
        let panels = page.panels.iter();
        panels
            .map(|panel| (panel.id.clone(), panel.lines[0].values.clone()))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        charts,
        [
            ("live-recording-cpu".into(), vec![None, Some(2.0)]),
            (
                "live-recording-footprint".into(),
                vec![Some(48.0), Some(64.0)]
            ),
        ]
    );
}

#[gpui::test]
fn a_shown_self_page_s_cards_read_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, the Self page's cards read what the recording
    // process spent in the newest second the files hold, as its charts do (TASK-224 AC #11).
    // Method: append two seconds ending a second ago, the newest after 20 ms of the recording
    // process's CPU time at a 64 MiB footprint, open Self over a reader of no recording, tick it,
    // and read its cards.
    let recording = recording_path("files-chart-self-cards");
    let spent = |cpu_ns, footprint_mebibytes: i64| {
        [
            ("recording_cpu_ns", cpu_ns),
            ("recording_footprint_bytes", footprint_mebibytes << 20),
        ]
    };
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [spent(10_000_000, 48), spent(20_000_000, 64)],
    );
    let page = page_from_files(cx, "self", recording);

    page.update(cx, LiveDashboard::tick);

    let cards = page.read_with(cx, |page, _| {
        let cards = page.summary_cards();
        cards
            .into_iter()
            .map(|card| (card.label, card.reading))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        cards,
        [
            ("Recording CPU".into(), "2%".into()),
            ("Recording memory footprint".into(), "64 MiB".into()),
        ]
    );
}

#[gpui::test]
fn a_self_page_over_files_holding_no_second_says_its_cards_have_no_reading(
    cx: &mut TestAppContext,
) {
    // Goal: in a test build given `--files`, a Self page whose files hold no second says its
    // cards have no reading, rather than speaking of a collector the files do not report on
    // (TASK-224 AC #11).
    // Method: open Self over a recording holding no second, tick it, and read its cards.
    let page = page_from_files(cx, "self", recording_path("files-chart-self-empty"));

    page.update(cx, LiveDashboard::tick);

    let cards = page.read_with(cx, |page, _| {
        let cards = page.summary_cards();
        cards
            .into_iter()
            .map(|card| (card.label, card.reading))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        cards,
        [
            ("Recording CPU".into(), "Unavailable".into()),
            ("Recording memory footprint".into(), "Unavailable".into()),
        ]
    );
}

#[gpui::test]
fn a_self_page_over_files_recorded_before_the_recording_process_s_costs_draws_no_line(
    cx: &mut TestAppContext,
) {
    // Goal: in a test build given `--files`, a recording made before the files held what the
    // recording process spent draws no line on the Self page and says its cards have no reading,
    // rather than drawing it as nothing spent (TASK-224 AC #11).
    // Method: append two seconds ending a second ago that hold the CPU's temperature alone, open
    // Self over them, tick it, and read each chart's line and each card.
    let recording = recording_path("files-chart-self-before");
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [[("cpu_celsius", 50)], [("cpu_celsius", 55)]],
    );
    let page = page_from_files(cx, "self", recording);

    page.update(cx, LiveDashboard::tick);

    let shown = page.read_with(cx, |page, _| {
        let lines = page
            .panels
            .iter()
            .map(|panel| panel.lines[0].values.clone());
        let cards = page.summary_cards().into_iter().map(|card| card.reading);
        (lines.collect::<Vec<_>>(), cards.collect::<Vec<_>>())
    });
    assert_eq!(
        shown,
        (
            vec![vec![None, None], vec![None, None]],
            vec!["Unavailable".into(), "Unavailable".into()]
        )
    );
}

#[gpui::test]
fn a_self_page_the_files_draw_lays_out_its_cards_over_its_charts(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, the Self page lays out its cards over its two
    // charts, as the pages of the Mac do, and none of the parts that tell of a collector's
    // reports, which the files do not hold (TASK-224 AC #11).
    // Method: open Self over a recording holding one second, tick it, and name its rows.
    let recording = recording_path("files-chart-self-rows");
    let spent = [
        ("recording_cpu_ns", 10_000_000),
        ("recording_footprint_bytes", 48 << 20),
    ];
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 1,
        [spent],
    );
    let page = page_from_files(cx, "self", recording);

    page.update(cx, LiveDashboard::tick);

    let rows = page.read_with(cx, |page, _| {
        let rows = page.reading_rows();
        let named = rows.iter().map(|row| match row {
            Row::Summary => vec!["Cards".to_owned()],
            Row::Charts { panels, .. } => panels.iter().map(|panel| panel.id.clone()).collect(),
            _ => vec!["Another row".to_owned()],
        });
        named.flatten().collect::<Vec<_>>()
    });
    assert_eq!(
        rows,
        ["Cards", "live-recording-cpu", "live-recording-footprint"]
    );
}

#[gpui::test]
fn a_self_page_the_files_draw_offers_the_range_and_its_seconds(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, the Self page offers the range picker and the way
    // back to the newest second, as every page of charts does, since its charts draw recorded
    // seconds (TASK-224 AC #11).
    // Method: open Self over a recording in a window and look for the range picker.
    let recording = recording_path("files-self-time-controls");
    Recording::open(&recording).unwrap();

    let (page, mut context) = window_from_files_on(cx, "self", recording, MORNING + 3);

    assert!(context.debug_bounds("time-range").is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_self_page_the_files_draw_says_it_shows_what_the_recording_process_costs(
    cx: &mut TestAppContext,
) {
    // Goal: in a test build given `--files`, the Self page's subtitle says what its cards and
    // charts show, the recording process's cost, rather than the collector diagnostics the
    // files do not hold (TASK-224 AC #11).
    // Method: open Self over a recording in a window and look for each subtitle.
    let recording = recording_path("files-self-subtitle");
    Recording::open(&recording).unwrap();

    let (page, mut context) = window_from_files_on(cx, "self", recording, MORNING + 3);

    let shown = [
        "page-subtitle:What the recording process costs.",
        "page-subtitle:Recording integrity, collection cost and Flightdeck pipeline diagnostics.",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_on_the_self_page_is_the_second_its_cards_read(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, a second held on the Self page shows what the
    // recording process spent in that second rather than in the newest (TASK-224 AC #11).
    // Method: append three seconds ending a second ago, the middle one after 20 ms of the
    // recording process's CPU time at a 56 MiB footprint, open Self over them in a window, hold
    // the middle second, and read the cards.
    let recording = recording_path("files-self-hold-cards");
    append_spent(&recording, [(10, 48), (20, 56), (40, 64)]);
    let (page, mut context) = window_from_files_on(cx, "self", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    hold_second(&page, &mut context, middle);

    let cards = page.read_with(&context, |page, _| {
        let cards = page.summary_cards();
        cards
            .into_iter()
            .map(|card| card.reading)
            .collect::<Vec<_>>()
    });
    assert_eq!(cards, ["2%", "56 MiB"]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_on_the_self_page_holds_the_page_moved_to(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, a hold made on the Self page holds every page, as a
    // hold made on any page does (TASK-224 AC #11, GLOSSARY Hold).
    // Method: append three seconds ending a second ago, open Self over them in a window, hold
    // the middle second, move to the CPU page, let it read the files, and read the second it
    // shows.
    let recording = recording_path("files-self-hold-every-page");
    append_spent(&recording, [(10, 48), (20, 56), (40, 64)]);
    let (page, mut context) = window_from_files_on(cx, "self", recording, now_second());
    let middle = newest_second(&page, &context) - 1;
    hold_second(&page, &mut context, middle);

    navigate(&page, &mut context, "cpu");
    page.update(&mut context, LiveDashboard::tick);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(middle));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_self_page_over_an_opened_recording_draws_what_its_recording_process_spent(
    cx: &mut TestAppContext,
) {
    // Goal: in a test build given `--files`, the Self page of a window showing a recording the
    // user opened draws what that recording's process spent, not the shown recording's (TASK-224
    // AC #10 and #11).
    // Method: append three seconds at a 48 MiB footprint to one recording and three at 64 MiB to
    // another, open Self over the first in a window, open the second, and read the footprint
    // chart's line.
    let shown = recording_of_footprint("files-self-open-shown", 48);
    let opened = recording_of_footprint("files-self-open-opened", 64);
    let (page, mut context) = window_from_files_on(cx, "self", shown, MORNING + 3);

    open(&page, &mut context, opened);

    let footprint = page.read_with(&context, |page, _| {
        let panel = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-recording-footprint");
        panel.map(|panel| panel.lines[0].values.clone())
    });
    assert_eq!(footprint, Some(vec![Some(64.0); 3]));
    close_dashboard_window(&mut context, &page);
}

/// A recording of three seconds from `MORNING` in which the recording process had a footprint of
/// `mebibytes` MiB.
fn recording_of_footprint(label: &str, mebibytes: i64) -> std::path::PathBuf {
    let path = recording_path(label);
    let second = [("recording_footprint_bytes", mebibytes << 20)];
    append_machine(
        &Recording::open(&path).unwrap(),
        [1; 16],
        MORNING,
        [second; 3],
    );
    path
}

/// Appends to `recording` one second for each of `spent`, ending a second ago, in which the
/// recording process spent the first number's milliseconds of CPU time and had a footprint of the
/// second number's MiB.
fn append_spent<const COUNT: usize>(recording: &std::path::Path, spent: [(i64, i64); COUNT]) {
    let seconds = spent.map(|(cpu_ms, footprint_mebibytes)| {
        [
            ("recording_cpu_ns", cpu_ms * 1_000_000),
            ("recording_footprint_bytes", footprint_mebibytes << 20),
        ]
    });
    let first = now_second() - u64::try_from(COUNT).unwrap();
    append_machine(
        &Recording::open(recording).unwrap(),
        [1; 16],
        first,
        seconds,
    );
}
