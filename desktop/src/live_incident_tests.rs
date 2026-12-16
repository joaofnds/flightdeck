use std::path::Path;

use recording_files::lifecycle::Recording;

use super::{APP_LIST_ROUTE, IncidentReads, KeyKind, Level, Query, ReadingName};
use crate::live_projection::files_projection::tests::{append_every_reading, recording_path};

const FIRST: u64 = 1_796_119_200;

fn query(path: &Path) -> Query {
    Query {
        recording: path.to_owned(),
        generation: 0,
        route: APP_LIST_ROUTE,
        seconds: FIRST..FIRST + 120,
        level: Level::Second,
        pixels: 900,
        newest_wall_ns: None,
        open_revision: 0,
        kind: KeyKind::Bundle,
        app: b"/Applications/Every.app".to_vec(),
        executable: b"every".to_vec(),
        held: None,
    }
}

#[test]
fn a_delayed_reply_cannot_win_even_after_returning_to_the_same_selection() {
    let path = recording_path("delayed-incident");
    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], FIRST);
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    let late = reads.start().unwrap().run();
    assert!(late.result.unwrap().is_ok());
    reads.select(Some(query(&path)));
    assert_eq!(reads.sequence, late.sequence);

    for selection in [
        Query {
            pixels: 600,
            ..query(&path)
        },
        Query {
            level: Level::TenSeconds,
            ..query(&path)
        },
        Query {
            seconds: FIRST..FIRST + 60,
            ..query(&path)
        },
        Query {
            executable: b"helper".to_vec(),
            ..query(&path)
        },
        query(&path),
    ] {
        reads.select(Some(selection));
        assert!(reads.start().is_none());
    }
    reads.finish(&late);

    assert!(reads.result.is_none());
    assert_eq!(reads.replaced, 4);
    assert_eq!(reads.discarded_pages, 1);
    let newest = reads.start().unwrap().run();
    reads.finish(&newest);
    assert_eq!(reads.result.unwrap().unwrap().measured, 2);
    assert!(reads.start().is_none());
}

#[test]
fn changing_the_hold_after_one_page_stops_before_the_second_run() {
    let path = recording_path("incident-two-runs");
    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], FIRST);
    append_every_reading(&recording, [2; 16], FIRST + 60);
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    let job = reads.start().unwrap();
    let mut pages = 0;
    let answer = job
        .read(&mut pages, |done| {
            if done == 1 {
                let held = ReadingName {
                    wall_second: FIRST + 61,
                    run: [2; 16],
                    part: 0,
                    tick: 1,
                };
                reads.select(Some(Query {
                    held: Some(held),
                    ..query(&path)
                }));
            }
            job.cancelled.load(std::sync::atomic::Ordering::Relaxed)
        })
        .unwrap();

    assert!(answer.is_none());
    assert_eq!(pages, 1);
    reads.finish(&super::Completion {
        sequence: job.sequence,
        pages,
        result: None,
    });
    let newest = reads.start().unwrap().run();
    reads.finish(&newest);
    assert_eq!(reads.result.unwrap().unwrap().measured, 1);
}

#[test]
fn reopening_discards_a_failure_and_closing_cancels_before_open() {
    let path = recording_path("missing-incident");
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    let failed = reads.start().unwrap().run();
    assert!(failed.result.unwrap().is_err());

    reads.invalidate();
    reads.select(Some(Query {
        generation: reads.generation,
        ..query(&path)
    }));
    reads.finish(&failed);
    assert!(reads.result.is_none());
    let retry = reads.start().unwrap();
    drop(reads);

    assert!(retry.run().result.is_none());
}

#[test]
fn closing_and_reopening_keeps_the_worker_slot_until_the_old_read_returns() {
    use crate::live_dashboard::LiveDashboard;
    use crate::live_request::Request;

    let path = recording_path("incident-reopen");
    let request = Request::of_route(APP_LIST_ROUTE.to_owned());
    let mut before = LiveDashboard::new_idle(request, None);
    before.incident.borrow_mut().select(Some(query(&path)));
    let old = before.incident.borrow_mut().start().unwrap();

    let after = LiveDashboard::restore(before.window_state());
    after.incident.borrow_mut().select(Some(query(&path)));
    assert!(after.incident.borrow_mut().start().is_none());

    let cancelled = old.run();
    assert!(cancelled.result.is_none());
    after.incident.borrow_mut().finish(&cancelled);
    assert!(after.incident.borrow_mut().start().is_some());
}

#[test]
fn the_same_selection_recovers_from_a_read_error_without_a_watch_event() {
    let path = recording_path("incident-retry");
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    let failed = reads.start().unwrap().run();
    reads.finish(&failed);
    assert!(reads.result.unwrap().is_err());
    let now = reads.failed_at.unwrap();
    assert!(!reads.retry_failed(now));
    assert!(reads.start().is_none());

    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], FIRST);
    assert!(reads.retry_failed(now + std::time::Duration::from_secs(2)));
    reads.select(Some(query(&path)));
    let retried = reads.start().unwrap().run();
    reads.finish(&retried);

    assert_eq!(reads.result.unwrap().unwrap().measured, 2);
}

#[gpui::test]
fn a_replaced_minute_refreshes_coverage_for_the_same_held_tick(cx: &mut gpui::TestAppContext) {
    // Goal: a pin keeps its tick but drops the coverage of the old minute.
    // Method: replace only the minute, with the selected process absent at the pin.
    coverage_after_replacement(cx, "sealed", Refresh::Wake, sealed_part);
}

#[gpui::test]
fn a_replaced_open_part_refreshes_coverage_for_the_same_held_tick(cx: &mut gpui::TestAppContext) {
    // Goal: a pinned process group follows a repaired part before it seals.
    // Method: rename a different open file onto the same run, minute and part.
    coverage_after_replacement(cx, "open", Refresh::Wake, open_part);
}

#[gpui::test]
fn polling_refreshes_held_coverage_after_a_sealed_minute_changes(cx: &mut gpui::TestAppContext) {
    // Goal: a page without a wake still follows a repair to a sealed minute.
    // Method: replace the minute under a pin and service only the page timer.
    coverage_after_replacement(cx, "sealed-poll", Refresh::Poll, sealed_part);
}

#[gpui::test]
fn polling_refreshes_a_replaced_open_part_above_the_watch_limit(cx: &mut gpui::TestAppContext) {
    // Goal: a failed watch leaves the page following replacements at each tick.
    // Method: leave sixteen older runs open beside the part under the pin.
    use super::super::tests::MORNING;
    use crate::live_projection::files_projection::tests::append_run;

    coverage_after_replacement(cx, "open-limit", Refresh::WatchLimit, |path| {
        let recording = Recording::open(path).unwrap();
        for run in 2..=17 {
            append_run(&recording, [run; 16], MORNING - 3_600);
        }
        open_part(path)
    });
}

fn sealed_part(path: &Path) -> std::path::PathBuf {
    use super::super::hold_tests::{minute_file, process_started};
    use super::super::tests::MORNING;

    process_started(&Recording::open(path).unwrap(), MORNING + 60);
    minute_file(path, [1; 16], MORNING)
}

fn open_part(path: &Path) -> std::path::PathBuf {
    use super::super::tests::MORNING;
    use recording_files::names::open_name;

    path.join("open")
        .join(open_name(MORNING / 60, [1; 16], 0).as_str())
}

#[derive(Clone, Copy)]
enum Refresh {
    Wake,
    Poll,
    WatchLimit,
}

fn coverage_after_replacement(
    cx: &mut gpui::TestAppContext,
    label: &str,
    refresh: Refresh,
    part: fn(&Path) -> std::path::PathBuf,
) {
    use super::super::app_list_tests::bundle_key;
    use super::super::apps_tests::STEADY;
    use super::super::groups_tests::{
        executable_filter, recording_of_programs_running, steady_groups,
    };
    use super::super::tests::{MORNING, hold_second, window_from_files_after};
    use super::super::watch::tests::{WAIT, signal_channel};
    use crate::live_dashboard::LiveDashboard;
    use recording_files::second::PROCESS_READINGS;

    let recording = |stage, ticks| {
        let readings = [0; PROCESS_READINGS];
        let path = recording_of_programs_running(
            &format!("coverage-{label}-{stage}"),
            steady_groups,
            &[(0, readings, ticks), (1, readings, 0..6)],
        );
        let file = part(&path);
        (path, file)
    };
    let (path, old) = recording("before", 0..6);
    let (_, new) = recording("after", 0..2);
    assert_eq!(old.file_name(), new.file_name());
    let (signal, signaled) = signal_channel();
    let (page, mut context) = window_from_files_after(cx, "apps", path, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
        page.request.executable = Some(executable_filter(b"steady"));
        if !matches!(refresh, Refresh::Poll) {
            page.files_chart_wake_with(signal);
        }
    });
    hold_second(&page, &mut context, MORNING + 3);
    let measured = |page: &LiveDashboard| page.incident.borrow().result.unwrap().unwrap().measured;
    assert_eq!(page.read_with(&context, |page, _| measured(page)), 1);

    std::fs::rename(new, old).unwrap();
    match refresh {
        Refresh::Wake => {
            assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
            page.update(&mut context, LiveDashboard::files_chart_wake);
        }
        Refresh::Poll | Refresh::WatchLimit => {
            page.update(&mut context, LiveDashboard::files_chart_tick);
        }
    }
    context.run_until_parked();

    page.update(&mut context, |page, cx| {
        assert_eq!(page.displayed_pin(), Some(MORNING + 3));
        assert_eq!(measured(page), 0);
        // An unchanged tick keeps the completed result available without a worker.
        page.files_chart_tick(cx);
        assert_eq!(measured(page), 0);
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn failed_coverage_keeps_the_previous_frame_until_the_retry_succeeds(
    cx: &mut gpui::TestAppContext,
) {
    // Hide the recording for one worker read. Check the visible time and
    // cancellation control on failure, then recover the pin with one retry.
    use super::super::app_list_tests::bundle_key;
    use super::super::apps_tests::STEADY;
    use super::super::groups_tests::{executable_filter, recording_of_programs, steady_groups};
    use super::super::tests::{MORNING, window_from_files_after};
    use recording_files::second::PROCESS_READINGS;

    let path = recording_of_programs(
        "coverage-retry",
        steady_groups,
        &[(0, [0; PROCESS_READINGS])],
    );
    let (page, mut context) =
        window_from_files_after(cx, "apps", path.clone(), MORNING + 6, |page| {
            page.request.app = Some(bundle_key(STEADY));
            page.request.executable = Some(executable_filter(b"steady"));
        });

    page.update(&mut context, |page, cx| {
        page.pin_second(MORNING + 2, cx);
        page.files_chart_read_page(cx, APP_LIST_ROUTE);

        // Only the worker sees the outage. The chart can still read on completion.
        let job = page.incident.borrow_mut().start().unwrap();
        let hidden = path.with_extension("hidden");
        std::fs::rename(&path, &hidden).unwrap();
        let failed = job.run();
        std::fs::rename(&hidden, &path).unwrap();
        assert!(failed.result.unwrap().is_err());
        page.incident.borrow_mut().finish(&failed);
        #[cfg(feature = "automation")]
        {
            assert_eq!(page.files_work_report()["pending"], true);
            assert!(!page.files_read_ended());
        }
        page.files_chart_read_page(cx, APP_LIST_ROUTE);
        assert_eq!(page.shown_second(), Some(MORNING + 5));
        assert_eq!(page.displayed_pin(), None);
        assert!(page.incident_status().unwrap().contains("Update failed"));
        assert!(page.held_reading().unwrap().failure.is_some());
    });
    context.run_until_parked();
    // Go to latest can release the requested pin even if every retry fails.
    assert!(context.debug_bounds("source-follow:Live").is_some());

    page.update(&mut context, |page, cx| {
        let later = std::time::Instant::now() + std::time::Duration::from_secs(3);
        assert!(page.incident.borrow_mut().retry_failed(later));
        page.incident_request(cx);
    });
    context.run_until_parked();
    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(page.displayed_pin(), Some(MORNING + 2));
        assert!(page.held_reading().unwrap().failure.is_none());
        assert!(!page.group_updating());
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn a_new_run_in_the_same_span_replaces_a_range_read() {
    let path = recording_path("incident-watch");
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    let range = reads.start().unwrap();
    reads.select(Some(Query {
        open_revision: 1,
        ..query(&path)
    }));
    let cancelled = range.run();
    assert!(cancelled.result.is_none());
    reads.finish(&cancelled);
    assert_eq!(reads.start().unwrap().query.open_revision, 1);
}

#[test]
fn a_permanent_error_gets_only_one_timer_retry() {
    let path = recording_path("incident-permanent");
    let mut reads = IncidentReads::default();
    reads.select(Some(query(&path)));
    for _ in 0..2 {
        let failed = reads.start().unwrap().run();
        reads.finish(&failed);
        reads.retry_failed(std::time::Instant::now() + std::time::Duration::from_secs(3));
    }

    assert!(reads.start().is_none());
    assert!(reads.result.unwrap().is_err());
}
