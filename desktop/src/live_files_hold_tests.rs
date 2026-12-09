use gpui::{Entity, TestAppContext, VisualTestContext};

use recording_files::lifecycle::Recording;
use recording_files::read::ReadingName;

use super::tests::{
    append_at, append_readouts, append_run_readouts, now_second, recording_of_every_reading,
    window_from_files_on,
};
use super::worker_tests::reads_a_page;
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};

#[gpui::test]
fn a_second_held_on_a_page_the_files_draw_asks_its_reader_nothing(cx: &mut TestAppContext) {
    // Goal: a second held on a page the files draw is read from the files, so the page asks its
    // reader for nothing, which would read the held second from the ring (TASK-224 AC #7;
    // TASK-224.7 scenario 1).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and look in the live reader's mailbox for a
    // page to read.
    let recording = recording_of_every_reading("files-hold-unasked");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    assert!(!reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: the readouts of a page the files draw show the held second's readings rather than
    // the newest second's (TASK-224 AC #7; TASK-224.7 scenario 2).
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open the CPU page over the files, hold the oldest second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-readouts");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_page_s_charts_keep_their_range_as_the_files_gain_a_second(cx: &mut TestAppContext) {
    // Goal: while a second is held, the charts keep the range they showed when the hold began,
    // though the recording goes on collecting (GLOSSARY Hold; TASK-224.7 scenario 3).
    // Method: append three seconds ending a second ago, open the Overview over the files, hold
    // the oldest, and note the seconds its charts show. Then append the clock's own second and
    // read the files again, as the watch's wake does.
    let path = recording_path("files-hold-range");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, "overview", path, now);
    hold(&page, &mut context, now - 3);
    let held = chart_windows(&page, &context);

    append_at(&mut appender, now, 3);
    page.update(&mut context, |page, cx| page.files_chart_read(cx));
    context.run_until_parked();

    assert_eq!(chart_windows(&page, &context), held);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_two_runs_read_shows_the_reading_the_hold_names(cx: &mut TestAppContext) {
    // Goal: where two runs read the held second, as a collector restart can, the page shows the
    // reading the hold names, as a pick of a line's highest names it, rather than the second's
    // newest (GLOSSARY Peak; TASK-224.7 scenario 4).
    // Method: append run 1's three seconds ending a second ago, at 50, 55 and 61.5 degrees, and
    // run 2's reading of the oldest of them at 70 degrees, which sorts after run 1's. Open the
    // CPU page over the files, hold run 1's reading of that second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-run");
    let opened = Recording::open(&recording).unwrap();
    let first = now_second() - 3;
    append_readouts(&opened, first, [(50.0, 0), (55.0, 1), (61.5, 2)]);
    append_run_readouts(&opened, [2; 16], first, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let named = ReadingName {
        wall_second: first,
        run: [1; 16],
        part: 0,
        tick: 0,
    };

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(named), cx);
    });
    context.run_until_parked();

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

/// The seconds each chart of `page` shows that is drawn against the clock.
fn chart_windows(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> Vec<TimeWindow> {
    page.read_with(context, |page, _| {
        page.panels
            .iter()
            .filter_map(|panel| panel.window)
            .collect()
    })
}

/// Holds `second` on `page`, as a click on a chart does.
fn hold(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    page.update(context, |page, cx| page.pin_second(second, cx));
    context.run_until_parked();
}

/// The newest second the files drew on `page`.
fn newest_second(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| page.files_anchor().unwrap().context_last)
}
