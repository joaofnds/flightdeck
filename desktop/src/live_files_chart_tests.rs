use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AppContext, Entity, TestAppContext};
use recording_files::lifecycle::Recording;

use super::super::{LiveDashboard, Presence};
use crate::chart_axes::TimeWindow;
use crate::live_projection::files_projection::tests::{append_run, recording_path};
use crate::live_source::Worker;
use crate::time_range::Range;

#[gpui::test]
fn a_shown_overview_draws_its_cpu_chart_from_the_files(cx: &mut TestAppContext) {
    // Goal: in a test build given `--files`, the Overview's CPU chart draws the seconds the
    // files hold (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, open Overview over a reader of no
    // recording drawing its CPU chart from the files, and tick it.
    let recording = recording_ending_now("files-chart-shown");
    let page = page_from_files(cx, "overview", recording);

    page.update(cx, LiveDashboard::tick);

    let all_cores = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
        cpu.map(|cpu| cpu.lines[0].values.clone())
    });
    assert_eq!(all_cores, Some(vec![None, Some(15.0), Some(30.0)]));
}

#[gpui::test]
fn the_files_chart_shows_the_range_the_page_picked(cx: &mut TestAppContext) {
    // Goal: the files' chart shows the range the user picked, laid against the files' newest
    // second, as the page's own charts are laid against theirs.
    // Method: append three seconds ending a second ago, open Overview over the files, pick the
    // last minute, and tick it.
    let (recording, newest) = recording_ending_now_at("files-chart-range");
    let page = page_from_files(cx, "overview", recording);
    page.update(cx, |page, cx| page.set_range(Range::minutes(1), cx));

    page.update(cx, LiveDashboard::tick);

    let window = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
        cpu.and_then(|cpu| cpu.window)
    });
    assert_eq!(
        window,
        Some(TimeWindow {
            first: newest - 59,
            span: 60
        })
    );
}

#[gpui::test]
fn files_the_page_cannot_read_show_why(cx: &mut TestAppContext) {
    // Goal: a read of the files that fails shows its error rather than an empty chart.
    // Method: open Overview over files of a recording that does not exist, and tick it.
    let page = page_from_files(cx, "overview", recording_path("files-chart-missing"));

    page.update(cx, LiveDashboard::tick);

    let error = page.read_with(cx, |page, _| page.error.clone());
    assert_eq!(
        error.as_deref(),
        Some("The recording's files could not be read: entity not found")
    );
}

#[gpui::test]
fn a_hidden_window_reads_no_file(cx: &mut TestAppContext) {
    // Goal: a window macOS hides reads none of the files, since nobody sees the chart they
    // would draw (TASK-224 AC #3).
    // Method: append three seconds ending a second ago, open Overview drawing its CPU chart
    // from the files, hide it, and tick it.
    let recording = recording_ending_now("files-chart-hidden");
    let page = page_from_files(cx, "overview", recording);
    page.update(cx, |page, _| page.presence = Presence::Hidden);

    page.update(cx, LiveDashboard::tick);

    assert_eq!(files_read(cx, &page), 0);
}

#[gpui::test]
fn a_page_other_than_overview_reads_no_file(cx: &mut TestAppContext) {
    // Goal: only Overview draws its CPU chart from the files, so no other page reads them.
    // Method: append three seconds ending a second ago, open the CPU page over the files, and
    // tick it.
    let recording = recording_ending_now("files-chart-cpu-page");
    let page = page_from_files(cx, "cpu", recording);

    page.update(cx, LiveDashboard::tick);

    assert_eq!(files_read(cx, &page), 0);
}

#[gpui::test]
fn a_page_that_names_a_second_reads_no_file(cx: &mut TestAppContext) {
    // Goal: the files' chart follows the newest second alone, so a page that shows an earlier
    // second, as a held one, reads none of them.
    // Method: append three seconds ending a second ago, open Overview over the files, name a
    // second in its request, and tick it.
    let recording = recording_ending_now("files-chart-named-second");
    let page = page_from_files(cx, "overview", recording);
    page.update(cx, |page, _| page.request.second = Some(1));

    page.update(cx, LiveDashboard::tick);

    assert_eq!(files_read(cx, &page), 0);
}

/// A recording of one run of three seconds, the newest a second before now.
fn recording_ending_now(label: &str) -> PathBuf {
    recording_ending_now_at(label).0
}

/// A recording of one run of three seconds, the newest a second before now, and that newest
/// second.
fn recording_ending_now_at(label: &str) -> (PathBuf, u64) {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let now_second = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    append_run(&recording, [1; 16], now_second - 3);
    (path, now_second - 1)
}

/// A page `route` over a reader of no recording, which draws Overview's CPU chart from
/// `recording`.
fn page_from_files(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
) -> Entity<LiveDashboard> {
    let worker = Worker::start(recording.with_extension("no-ring")).unwrap();
    cx.new(|_| {
        let mut page = LiveDashboard::new(worker, route.into(), None);
        page.draw_cpu_from_files(recording);
        page
    })
}

/// The files `page` has opened to draw its CPU chart.
fn files_read(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> u64 {
    page.read_with(cx, |page, _| {
        let Some(chart) = &page.files_chart else {
            unreachable!("the page draws its CPU chart from the files");
        };
        chart.reader.files_read()
    })
}
