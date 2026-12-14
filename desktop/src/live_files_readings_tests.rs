use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;
use recording_files::second::{Absence, Attribution, DISK_WRITTEN_BYTES, PROCESS_READINGS, Usage};

use super::app_list_tests::bundle_key;
use super::apps_tests::{SURGE, recording_of_processes, recording_of_usages};
use super::tests::{
    MORNING, SECOND_NS, narrowed_to_spans, window_from_files_after, window_from_files_on,
};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::live_request::app_key_bytes_hex;
use crate::time_range::Range;

#[gpui::test]
fn two_disk_observations_in_one_second_do_not_count_as_two_processes(cx: &mut TestAppContext) {
    // Goal: a chart combining two ticks cannot count the same process twice.
    // Method: read Steady's process twice in one wall second, refuse one disk counter in
    // the second tick and look for the combined subtotal without a process count.
    let path = recording_path("app-disk-combined-ticks");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..3 {
        tick_at(&mut second, MORNING + tick.min(1), tick);
        let mut process = super::apps_tests::app_process(0, [0; PROCESS_READINGS]);
        if tick == 2 {
            process.usage.withhold(DISK_WRITTEN_BYTES, Absence::Refused);
        }
        second.processes.push(process);
        let outcome = appender.append(&second, super::groups_tests::steady_groups);
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let (page, mut context) = window_from_files_on(cx, "apps", path, MORNING + 2);

    page_shown_whole(&page, &mut context);

    let legend = "chart-legend:live-app-disk:Steady:0 B/s combined · known subtotal";
    assert!(context.debug_bounds(legend).is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_s_disk_chart_notes_no_coverage_where_the_files_knew_every_process(
    cx: &mut TestAppContext,
) {
    // Goal: the Apps page's disk chart of an App the files drew reads its bytes alone where the
    // files knew the disk bytes of every process of the App (TASK-224.7 N7).
    // Method: append ticks 0 to 5 of Surge's one process, open the Apps page over the files, and
    // look for the disk chart's legend reading.
    let processes = [(101, 1, SECOND_NS, Attribution::App)];
    let recording = recording_of_processes("the_app_s_disk_chart_notes_no_coverage", &processes);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page_shown_whole(&page, &mut context);

    let legends = [
        "chart-legend:live-app-disk:Surge:0 B/s",
        "chart-legend:live-app-disk:Surge:0 B/s · coverage unavailable",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(legends, [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_s_disk_chart_counts_the_processes_the_files_did_not_know(cx: &mut TestAppContext) {
    // Goal: the Apps page's disk chart of an App the files drew reads its bytes as the subtotal of
    // the processes the files knew the disk bytes of, and counts those they did not (TASK-224.7
    // N7).
    // Method: append ticks 0 to 5 of Surge's two processes, the second of which exec'd so the
    // collector withheld its counters, open the Apps page over the files, and look for the disk
    // chart's legend and headline readings.
    let processes = [
        (101, 1, SECOND_NS, Attribution::App),
        (102, 1, SECOND_NS, Attribution::WithheldAcrossExec),
    ];
    let recording = recording_of_processes("the_app_s_disk_chart_counts", &processes);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page_shown_whole(&page, &mut context);

    let readings = [
        "chart-legend:live-app-disk:Surge:0 B/s · known subtotal · 1 measured · 1 unavailable",
        "chart-reading:live-app-disk:0 B/s *",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(readings, [true, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_s_disk_chart_of_spans_notes_a_subtotal_without_counting_processes(
    cx: &mut TestAppContext,
) {
    // Goal: where the Apps page's disk chart reads spans, it reads a point some of whose
    // processes the files did not know the bytes of as a subtotal, and counts no processes,
    // since the files keep no count of a span's processes (TASK-224.7 N7).
    // Method: append ticks 0 to 5 of Surge's two processes, the second of which exec'd so the
    // collector withheld its counters, open the Apps page over the files, pick an hour in a
    // window 650 points wide, which draws a point for each ten seconds, and look for the disk
    // chart's legend and headline readings.
    let processes = [
        (101, 1, SECOND_NS, Attribution::App),
        (102, 1, SECOND_NS, Attribution::WithheldAcrossExec),
    ];
    let recording = recording_of_processes("the_app_s_disk_chart_of_spans", &processes);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });

    narrowed_to_spans(&page, &mut context, 650.0);

    let readings = [
        "chart-legend:live-app-disk:Surge:0 B/s combined · known subtotal",
        "chart-reading:live-app-disk:0 B/s combined *",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(readings, [true, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_s_disk_chart_of_spans_notes_no_subtotal_where_the_files_knew_every_process(
    cx: &mut TestAppContext,
) {
    // Goal: where the Apps page's disk chart reads spans, it reads a point whose processes the
    // files knew the bytes of as the App's whole bytes, with no note of a subtotal.
    // Method: start with a baseline, then read the next span, where every tick has elapsed
    // time. Pick an hour in a window 650 points wide and inspect the disk chart's legend.
    let recording = super::apps_tests::recording_of_apps(
        ("the_app_s_disk_chart_of_spans_known", 12),
        recording_files::second::USER_NS,
        [0, SECOND_NS],
    );
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 12);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });

    narrowed_to_spans(&page, &mut context, 650.0);

    let legends = [
        "chart-legend:live-app-disk:Surge:0 B/s combined",
        "chart-legend:live-app-disk:Surge:0 B/s combined · known subtotal",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(legends, [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_named_group_s_disk_chart_counts_the_processes_the_files_did_not_know(cx: &mut TestAppContext) {
    // Goal: the Apps page's disk chart of the process group the page names, which the files
    // drew, reads its bytes read and its bytes written each as the subtotal of the group's
    // processes the files knew those bytes of, and counts those they did not (TASK-224.7 N7).
    // Method: append ticks 0 to 5 of Surge's two processes of executable surge, macOS refusing
    // the second's bytes written alone, open the Apps page over the files naming Surge and its
    // surge group, and look for the group disk chart's legend readings.
    let mut refused = Usage::read([0; PROCESS_READINGS]);
    refused.withhold(DISK_WRITTEN_BYTES, Absence::Refused);
    let processes = [
        (101, 1, Usage::read([0; PROCESS_READINGS]), Attribution::App),
        (102, 1, refused, Attribution::App),
    ];
    let recording = recording_of_usages("a_named_group_s_disk_chart_counts", &processes);
    let filter = format!("hex:{}", app_key_bytes_hex(b"surge"));
    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(SURGE));
        page.request.executable = Some(filter);
    });

    page_shown_whole(&page, &mut context);

    let legends = [
        "chart-legend:live-process-group-disk:surge read:0 B/s",
        "chart-legend:live-process-group-disk:surge written:0 B/s · known subtotal · 1 measured \
        · 1 unavailable",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(legends, [true, true]);
    close_dashboard_window(&mut context, &page);
}

/// Makes the window of `page` tall enough to show the Apps page whole, its totals charts below
/// its process groups, and lets a frame draw it, so its reads take the totals' measures.
fn page_shown_whole(page: &Entity<LiveDashboard>, context: &mut VisualTestContext) {
    context.simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(4000.0)));
    context.run_until_parked();
    page.update(context, |_, cx| cx.notify());
    context.run_until_parked();
}
