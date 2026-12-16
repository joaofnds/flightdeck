use gpui::TestAppContext;
use recording_files::exit::{
    ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPU, FinalCPUUnavailable, Image,
};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    EventKind, ExitNoticed, PROCESS_READINGS, RESIDENT_BYTES, Second, SecondEvent, USER_NS,
};

use super::all_groups::{GROUPS_CPU_PLOT, open_example_groups};
use super::apps_layout::{example_process, example_program};
use super::{InputDriver, OPENED_SECOND, PlotExit};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

#[gpui::test]
fn a_pending_group_change_keeps_moves_on_the_old_plot_out_of_the_new_group(
    cx: &mut TestAppContext,
) {
    // Draw the worker plot while the renderer group loads and move before its
    // coverage arrives. The two groups share the same chart identifier.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let position = driver.second_position(NAMED_CPU_PLOT, 898.5 / 900.0);

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.select_executable(Some(format!(
                "hex:{}",
                crate::live_request::app_key_bytes_hex(b"renderer")
            )));
            page.files_chart_wake(cx);
        });
        window.refresh();
        window.draw(cx).clear(cx);
        assert!(driver.view.read(cx).group_updating());
        super::hover::dispatch_move(window, cx, position);
        assert!(driver.view.read(cx).preview.is_none());
    });
    driver.context.run_until_parked();
    harness.teardown();
}

#[gpui::test]
fn a_pending_group_hover_ends_unfinished_on_navigation(cx: &mut TestAppContext) {
    // Navigate before the worker can complete a named group's hover and look
    // for that hover in the report, with no successful time.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");

    driver.context.update(|window, cx| {
        draw_group_hover(&driver.view, OPENED_SECOND - 3, window, cx);
        assert!(driver.view.read(cx).group_updating());
        driver
            .view
            .update(cx, |page, cx| page.navigate("overview", cx));
    });
    driver.context.run_until_parked();

    assert_eq!(
        driver.hovers(),
        [crate::live_hover::timings::tests::TimedHover::unfinished(
            "apps",
            OPENED_SECOND - 3
        )]
    );
    harness.teardown();
}

#[gpui::test]
fn expired_group_totals_are_hidden_before_the_worker_returns(cx: &mut TestAppContext) {
    // Goal: a previous group cannot lend expired samples to a pending selection.
    // Method: expire every tick and inspect the first read before the worker can answer.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.expect_readings(&["process-history-state:CPU samples · 4 measured · 4 unavailable"]);

    keep_examples_from(driver, 6);
    driver.view.update(&mut driver.context, |page, cx| {
        page.files_chart_read(cx);
        assert!(!page.group_updating());
        assert!(
            !page
                .incident_status()
                .is_some_and(|text| text.contains("4 measured"))
        );
    });
    driver.context.run_until_parked();

    assert!(
        !driver
            .reading_is_visible("process-history-state:CPU samples · 4 measured · 4 unavailable")
    );
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_tick_checks_process_retention_in_the_background(cx: &mut TestAppContext) {
    // Leave the search before the executor runs the tick's retention check.
    // A late answer must release the worker without restoring the search.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.click("Find process");

    driver.context.update(|window, cx| {
        driver.view.update(cx, LiveDashboard::tick);
        assert_eq!(driver.view.read(cx).incident_report()["active"], true);
        driver
            .view
            .update(cx, |page, cx| page.process_back(window, cx));
    });
    driver.context.run_until_parked();

    driver.view.read_with(&driver.context, |page, _| {
        assert_eq!(page.incident_report()["active"], false);
        assert!(!page.inspecting_processes());
    });
    harness.teardown();
}

#[gpui::test]
fn a_process_search_started_during_an_open_keeps_its_recording(cx: &mut TestAppContext) {
    // Choose Find process on the visible chart while an empty recording opens.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    let opened = super::InputHarness::recording();
    Recording::open(&opened).unwrap();

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.begin_recording(opened, cx).detach();
            page.find_processes(window, cx);
        });
    });
    driver.context.run_until_parked();

    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    harness.teardown();
}

#[gpui::test]
fn a_process_group_picked_during_an_open_keeps_its_recording(cx: &mut TestAppContext) {
    // Pick a group still on screen while a recording without it opens.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    let opened = super::InputHarness::recording();
    Recording::open(&opened).unwrap();

    driver.view.update(&mut driver.context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.select_executable(Some(WORKER_FILTER.into()));
        cx.notify();
    });
    driver.context.run_until_parked();

    driver.expect_readings(&NAMED_NEWEST_READINGS);
    harness.teardown();
}

#[gpui::test]
fn back_to_apps_draws_before_the_new_readings_arrive(cx: &mut TestAppContext) {
    // Collect two seconds during the search. Draw Back before the executor
    // can run, then let the refresh replace the previous chart.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.click("Find process");
    driver.collect_helper_alone(2);

    driver.context.update(|window, cx| {
        driver
            .view
            .update(cx, |page, cx| page.process_back(window, cx));
        window.refresh();
        window.draw(cx).clear(cx);
        assert_eq!(driver.view.read(cx).shown_second(), Some(OPENED_SECOND - 1));
        assert!(driver.view.read(cx).files_loading());
    });
    driver.context.run_until_parked();

    driver.view.read_with(&driver.context, |page, _| {
        assert_eq!(page.shown_second(), Some(OPENED_SECOND + 1));
        assert!(!page.files_loading());
    });
    harness.teardown();
}

#[gpui::test]
fn a_tick_before_the_redraw_does_not_strand_a_process_search(cx: &mut TestAppContext) {
    // Queue a search and a timer tick in one turn, before the next render
    // can start the search. Both need the same worker slot.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.click("Find process");
    driver.click("process-member:worker:10:1:10");

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.process_results_back(window, cx);
            page.tick(cx);
        });
    });
    driver.context.run_until_parked();

    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    harness.teardown();
}

#[gpui::test]
fn a_process_detail_stops_showing_an_expired_process(cx: &mut TestAppContext) {
    // Goal: a process search freezes its time window but respects retention.
    // Method: expire one sample, then the whole run, ticking the same open detail.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.click("Find process");
    driver.click("process-member:worker:10:1:10");
    driver.expect_readings(&["process-detail:worker:10:1:10", "process-coverage:2:2"]);

    keep_examples_from(driver, 3);
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();
    driver.expect_readings(&["process-detail:worker:10:1:10", "process-coverage:2:1"]);

    keep_examples_from(driver, 6);
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();

    assert!(!driver.reading_is_visible("process-detail:worker:10:1:10"));
    assert!(!driver.reading_is_visible("process-member:worker:10:1:10"));
    harness.teardown();
}

fn keep_examples_from(driver: &InputDriver, first: u64) {
    use recording_files::directory::Directory;
    use recording_files::retention::{Clock, ClockReading, RetentionPeriod};

    let directory = Directory::open(&driver.shown_recording()).unwrap();
    RetentionPeriod::from_seconds(60)
        .unwrap()
        .write(&directory)
        .unwrap();
    // The example run starts at stamp one and ends at five.
    let now = (60 + first) * 1_000_000_000;
    Clock::started_at(&ClockReading {
        boot: 1,
        continuous_ns: now,
        wall_ns: now,
    })
    .write(&directory)
    .unwrap();
}

#[gpui::test]
fn the_group_keeps_both_workers_after_the_last_second_they_ran(cx: &mut TestAppContext) {
    // Replace both workers with a helper, then find the workers in the
    // selected group and inspect one by PID without returning to an old tick.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.collect_helper_alone(2);

    driver.click("Find process");
    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    assert!(driver.reading_is_visible("process-member:worker:11:1:11"));
    assert!(!driver.reading_is_visible("process-member:helper:12:1:12"));

    driver.context.simulate_input("11");
    driver.context.run_until_parked();
    assert!(!driver.reading_is_visible("process-member:worker:10:1:10"));
    driver.click("process-member:worker:11:1:11");
    assert!(driver.reading_is_visible("process-detail:worker:11:1:11"));
    assert!(driver.reading_is_visible("process-coverage:2:2"));
    driver.click("Back to Apps");
    driver.expect_readings(&["process-group-picker:Selected group is not on this process page"]);
    harness.teardown();
}

#[gpui::test]
fn a_new_search_includes_a_program_change_since_the_previous_list(cx: &mut TestAppContext) {
    // The same creation exits as a helper after the worker list is on screen.
    // The card reads the exit, and returning searches the recording again.
    use recording_files::second::{EventKind, ExitNoticed, SecondEvent};
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    let recording = Recording::open(&driver.shown_recording()).unwrap();
    driver.click("Find process");
    driver.context.simulate_input("10");
    driver.context.run_until_parked();
    assert!(!driver.reading_is_visible("process-member:helper:10:1:10"));

    let mut writer = appender_start(&recording, [2; 16]);
    let mut tick = Second::new();
    tick_at(&mut tick, OPENED_SECOND - 1, 0);
    let mut identity = example_process(10, 1, [0; PROCESS_READINGS]).identity;
    identity.pid_version = 1;
    tick.events.push(SecondEvent {
        number: 1,
        identity,
        program: 1,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        exit: None,
    });
    assert_eq!(writer.append(&tick, example_program), Outcome::Written);
    writer.close();

    driver.click("process-member:worker:10:1:10");
    driver.expect_readings(&["process-detail:worker:10:1:10", "process-exit:Exited"]);
    assert!(!driver.reading_is_visible("process-member:worker:10:1:10"));
    driver.click("Back to results");
    driver.expect_readings(&[
        "process-member:worker:10:1:10",
        "process-member:helper:10:1:10",
    ]);
    harness.teardown();
}

#[gpui::test]
fn process_search_keeps_the_run_of_the_pinned_reading(cx: &mut TestAppContext) {
    // At one wall second the first run saw the worker and the second
    // saw a helper and a new worker with the same PID. Expand the exact
    // selection to inspect the later creation independently.
    let path = super::InputHarness::recording();
    let recording = Recording::open(&path).unwrap();
    let second = OPENED_SECOND - 1;
    for (run, pid, program) in [(1, 10, 0), (2, 12, 1)] {
        let mut writer = appender_start(&recording, [run; 16]);
        let mut tick = Second::new();
        tick_at(&mut tick, second, 0);
        tick.processes
            .push(example_process(pid, program, [0; PROCESS_READINGS]));
        if run == 2 {
            let mut reused = example_process(10, 0, [0; PROCESS_READINGS]);
            reused.identity.unique_id = 17;
            tick.processes.push(reused);
        }
        assert_eq!(writer.append(&tick, example_program), Outcome::Written);
        writer.close();
    }
    let mut harness = super::InputHarness::open_over(cx, "apps", path);
    let driver = &mut harness.driver;
    let selected = crate::live_hover::Target::of_name(recording_files::read::ReadingName {
        wall_second: second,
        run: [1; 16],
        part: 0,
        tick: 0,
    });
    driver.view.update(&mut driver.context, |page, cx| {
        page.pin_target(selected, cx);
    });
    driver.context.run_until_parked();

    driver.click("Find process");
    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    assert!(!driver.reading_is_visible("process-member:helper:12:1:12"));
    driver.click("Whole range");
    assert!(driver.reading_is_visible("process-member:helper:12:1:12"));
    driver.click("process-member:worker:10:1:17");
    assert!(driver.reading_is_visible("process-detail:worker:10:1:17"));
    driver.press("escape");
    assert!(driver.reading_is_visible("Find process"));
    harness.teardown();
}

#[gpui::test]
fn an_exit_between_samples_has_exact_cpu_and_no_invented_rate(cx: &mut TestAppContext) {
    // Goal: a verified final reading is an exact total, kept apart from any sampled rate.
    // Method: record a worker that exited without a sample, then inspect it.
    let cpu = ExitCPU::Verified(FinalCPU {
        user_ns: Some(280_000_001),
        system_ns: Some(20_000_002),
        start_awake_ns: Some(WORKER_START_AWAKE_NS),
    });
    let mut harness = inspect_exited_worker(cx, cpu);

    harness.driver.expect_readings(&[
        "process-detail:worker:42:1:42",
        "process-coverage:0:0",
        "process-rate:Exited · No sampled rate · 0 measured · 0 unavailable",
        "process-split:0 ns:300000003 ns",
        "process-total:300000003 ns",
        "process-counter:User:280000001 ns:Unavailable:280000001 ns",
        "process-counter:System:20000002 ns:Unavailable:20000002 ns",
    ]);
    assert!(!harness.driver.reading_is_visible(MINIMUM_REASON));
    harness.teardown();
}

#[gpui::test]
fn an_exit_without_a_verified_total_shows_the_last_measured_cpu_as_a_minimum(
    cx: &mut TestAppContext,
) {
    // Goal: CPU last measured before an unverified exit reads as a lower bound, never a total.
    // Method: record a minimum exit, then inspect it and look for an exact total or a split.
    let cpu = ExitCPU::Minimum {
        user_ns: 280_000_001,
        system_ns: 20_000_002,
        reason: FinalCPUUnavailable::UsageGone,
    };
    let mut harness = inspect_exited_worker(cx, cpu);

    harness.driver.expect_readings(&[
        "process-detail:worker:42:1:42",
        "process-rate:Exited · No sampled rate · 0 measured · 0 unavailable",
        "process-total:At least 300000003 ns",
        MINIMUM_REASON,
        "process-counter:User:At least 280000001 ns:Unavailable:Unavailable",
        "process-counter:System:At least 20000002 ns:Unavailable:Unavailable",
    ]);
    assert!(
        !harness
            .driver
            .reading_is_visible("process-total:300000003 ns")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("process-split:0 ns:300000003 ns")
    );
    harness.teardown();
}

#[gpui::test]
fn a_minimum_of_zero_is_still_a_measured_minimum(cx: &mut TestAppContext) {
    // Goal: zero measured CPU is a reading, so it stays a lower bound and not a gap.
    // Method: record a minimum exit whose counters were both zero.
    let cpu = ExitCPU::Minimum {
        user_ns: 0,
        system_ns: 0,
        reason: FinalCPUUnavailable::UsageRefused,
    };
    let mut harness = inspect_exited_worker(cx, cpu);

    harness.driver.expect_readings(&[
        "process-total:At least 0 ns",
        MINIMUM_REASON,
        "process-counter:User:At least 0 ns:Unavailable:Unavailable",
        "process-counter:System:At least 0 ns:Unavailable:Unavailable",
    ]);
    harness.teardown();
}

#[gpui::test]
fn a_minimum_whose_sum_overflows_has_no_total(cx: &mut TestAppContext) {
    // Goal: a lower bound never wraps or saturates into a made-up total.
    // Method: record a minimum exit whose counters add past the largest u64.
    let cpu = ExitCPU::Minimum {
        user_ns: u64::MAX,
        system_ns: 1,
        reason: FinalCPUUnavailable::UsageGone,
    };
    let mut harness = inspect_exited_worker(cx, cpu);

    harness.driver.expect_readings(&[
        "process-total:Unavailable",
        MINIMUM_REASON,
        "process-counter:User:At least 18446744073709551615 ns:Unavailable:Unavailable",
        "process-counter:System:At least 1 ns:Unavailable:Unavailable",
    ]);
    harness.teardown();
}

#[gpui::test]
fn an_exit_without_any_final_cpu_stays_unavailable(cx: &mut TestAppContext) {
    // Goal: an exit with no CPU reading shows no total, no minimum and no zero in its place.
    // Method: record an unavailable exit, then inspect it.
    let cpu = ExitCPU::Unavailable(FinalCPUUnavailable::UsageGone);
    let mut harness = inspect_exited_worker(cx, cpu);

    harness.driver.expect_readings(&[
        "process-detail:worker:42:1:42",
        "process-rate:Exited · No sampled rate · 0 measured · 0 unavailable",
        "process-total:Unavailable",
        "process-counter:User:Unavailable:Unavailable:Unavailable",
        "process-counter:System:Unavailable:Unavailable:Unavailable",
    ]);
    assert!(!harness.driver.reading_is_visible(MINIMUM_REASON));
    assert!(!harness.driver.reading_is_visible("process-total:0 ns"));
    harness.teardown();
}

const MINIMUM_REASON: &str = "process-total-reason:Last measured before exit · no verified total";
const WORKER_START_AWAKE_NS: u64 = 1_100_000_000;

/// Records a worker that exited between samples with `cpu` as its final CPU, then opens
/// the recording, searches all groups for it by name and selects it.
fn inspect_exited_worker(cx: &mut TestAppContext, cpu: ExitCPU) -> super::InputHarness {
    // A failed final usage read also leaves the exit clock unread.
    let exit_awake_ns = match cpu {
        ExitCPU::Verified(_) => Ok(1_900_000_000),
        ExitCPU::Minimum { .. } | ExitCPU::Unavailable(_) => Err(ExitTimeUnavailable::Unread),
    };
    let path = super::InputHarness::recording();
    let recording = Recording::open(&path).unwrap();
    let mut writer = appender_start(&recording, [1; 16]);
    let mut tick = Second::new();
    tick_at(&mut tick, OPENED_SECOND - 3, 0);
    assert_eq!(writer.append(&tick, example_program), Outcome::Written);
    tick_at(&mut tick, OPENED_SECOND - 2, 1);
    let mut identity = example_process(42, 0, [0; PROCESS_READINGS]).identity;
    identity.start_awake_ns = WORKER_START_AWAKE_NS;
    tick.events.push(SecondEvent {
        number: 1,
        identity,
        program: 0,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        exit: Some(ExitEvidence {
            watched_unique_id: std::num::NonZeroU64::new(identity.unique_id),
            pid_version: Some(identity.pid_version),
            parent: None,
            exit_awake_ns,
            cpu,
            image: Ok(Image {
                first_tick: 1,
                last_tick: 1,
            }),
        }),
    });
    assert_eq!(writer.append(&tick, example_program), Outcome::Written);
    tick_at(&mut tick, OPENED_SECOND - 1, 2);
    assert_eq!(writer.append(&tick, example_program), Outcome::Written);
    writer.close();
    let mut harness = super::InputHarness::open_over(cx, "apps", path);
    let driver = &mut harness.driver;
    driver.click("Find process");
    driver.context.simulate_input("WORK");
    driver.context.run_until_parked();
    driver.click("process-member:worker:42:1:42");
    harness
}

#[gpui::test]
fn rapid_group_previews_publish_the_reading_and_coverage_together(cx: &mut TestAppContext) {
    // Draw twice without yielding to the worker. The complete window stays
    // visible until the second hover wins, even if the first reply arrives.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let page = &driver.view;
    let before = page.read_with(&driver.context, |page, _| page.shown_second());

    driver.context.update(|window, cx| {
        for second in [OPENED_SECOND - 3, OPENED_SECOND - 2] {
            draw_group_hover(page, second, window, cx);

            let drawn = page.read(cx);
            assert_eq!(drawn.shown_second(), before);
            assert_eq!(drawn.reading_target(), None);
            assert_eq!(
                drawn.incident_status().as_deref(),
                Some("CPU samples · 4 measured · 4 unavailable · Updating…")
            );
        }
    });
    driver.context.run_until_parked();

    page.read_with(&driver.context, |page, _| {
        assert_eq!(page.shown_second(), Some(OPENED_SECOND - 2));
        assert_eq!(
            page.incident_status().as_deref(),
            Some("CPU samples · 2 measured · 0 unavailable")
        );
    });
    harness.teardown();
}

#[gpui::test]
fn pinning_a_pending_preview_never_marks_a_different_reading(cx: &mut TestAppContext) {
    // Commit the hover before the background reply can reach the window.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let page = &driver.view;
    let second = OPENED_SECOND - 2;

    driver.context.update(|window, cx| {
        draw_group_hover(page, second, window, cx);
        page.update(cx, |page, cx| page.pin_second(second, cx));
        window.refresh();
        window.draw(cx).clear(cx);

        let drawn = page.read(cx);
        assert_eq!(drawn.displayed_pin(), None);
        assert_eq!(drawn.reading_target(), None);
        assert_eq!(drawn.shown_second(), Some(OPENED_SECOND - 1));
    });
    driver.context.run_until_parked();

    page.read_with(&driver.context, |page, _| {
        assert_eq!(page.shown_second(), Some(second));
        assert_eq!(page.displayed_pin(), Some(second));
    });
    driver.expect_readings(&NAMED_HOVERED_READINGS);
    harness.teardown();
}

#[gpui::test]
fn the_next_preview_keeps_the_pin_adopted_from_a_completed_hover(cx: &mut TestAppContext) {
    // Pin a resolved hover without moving the cursor, then draw a new
    // preview before its worker finishes. The saved pin must stay put.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let second = OPENED_SECOND - 2;
    driver.hover_second_on(NAMED_CPU_PLOT, second);
    driver
        .view
        .update(&mut driver.context, |page, cx| page.pin_second(second, cx));
    driver.context.run_until_parked();

    driver.context.update(|window, cx| {
        draw_group_hover(&driver.view, OPENED_SECOND - 3, window, cx);
        let drawn = driver.view.read(cx);
        assert_eq!(drawn.shown_second(), Some(second));
        assert_eq!(drawn.displayed_pin(), Some(second));
        assert!(drawn.displayed_pause());
    });
    driver.context.run_until_parked();
    harness.teardown();
}

#[gpui::test]
fn process_search_uses_the_visible_pin_during_a_new_preview(cx: &mut TestAppContext) {
    // The preview has replaced the decoder's second, but its coverage has
    // not arrived. Open search before the window can publish that preview.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let second = OPENED_SECOND - 2;
    driver
        .view
        .update(&mut driver.context, |page, cx| page.pin_second(second, cx));
    driver.context.run_until_parked();

    driver.context.update(|window, cx| {
        draw_group_hover(&driver.view, OPENED_SECOND - 3, window, cx);
        assert!(driver.view.read(cx).group_updating());
        assert_eq!(driver.view.read(cx).shown_second(), Some(second));
        driver
            .view
            .update(cx, |page, cx| page.find_processes(window, cx));
    });
    driver.context.run_until_parked();

    driver.click("process-member:worker:10:1:10");
    assert!(driver.reading_is_visible("process-coverage:1:0"));
    harness.teardown();
}

#[gpui::test]
fn the_frame_after_a_gap_waits_for_the_new_readings_coverage(cx: &mut TestAppContext) {
    // The fourth second before the clock has no tick. A pending hover
    // must keep the gap and must not restore a sample count from before it.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let page = &driver.view;

    driver.context.update(|window, cx| {
        for second in [OPENED_SECOND - 4, OPENED_SECOND - 2] {
            draw_group_hover(page, second, window, cx);
            assert_eq!(page.read(cx).shown_second(), Some(OPENED_SECOND - 4));
        }
        assert_eq!(
            page.read(cx).incident_status().as_deref(),
            Some("Updating CPU samples…")
        );
    });
    driver.context.run_until_parked();

    driver.expect_readings(&NAMED_HOVERED_READINGS);
    harness.teardown();
}

#[gpui::test]
fn an_append_before_the_worker_opens_is_in_the_plot_and_the_sample_count(cx: &mut TestAppContext) {
    // Fill a gap in a dragged interval after the frame asks for coverage,
    // before the worker runs. No watch or timer repairs the displayed chart.
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    let recording = Recording::open(&driver.shown_recording()).unwrap();
    let mut appender = appender_start(&recording, [2; 16]);
    let mut tick = Second::new();
    tick_at(&mut tick, OPENED_SECOND - 4, 0);
    tick.processes
        .push(example_process(10, 0, [0; PROCESS_READINGS]));

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.select_range(
                crate::time_range::Range::Between {
                    first: OPENED_SECOND - 12,
                    last: OPENED_SECOND - 2,
                },
                cx,
            );
        });
        window.refresh();
        window.draw(cx).clear(cx);
        assert!(driver.view.read(cx).group_updating());
        assert_eq!(appender.append(&tick, example_program), Outcome::Written);
        appender.close();
    });
    driver.context.run_until_parked();

    let count = driver.panel_reading("live-process-group-cpu", |panel| {
        panel.places.as_ref().unwrap().len()
    });
    assert_eq!(count, 4);
    assert!(
        driver.reading_is_visible("process-history-state:CPU samples · 2 measured · 5 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn a_drag_before_the_held_second_counts_the_dragged_interval(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.drag_across(NAMED_CPU_PLOT, 0.25, 0.75);

    let driver = &harness.driver;
    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 0 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn a_drag_ending_at_the_newest_tick_counts_the_entire_stretch(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    let driver = &mut harness.driver;
    driver.view.update(&mut driver.context, |page, cx| {
        page.select_range(
            crate::time_range::Range::Between {
                first: OPENED_SECOND - 20,
                last: OPENED_SECOND - 1,
            },
            cx,
        );
    });
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 4 measured · 4 unavailable")
    );

    // The second is unchanged but the coverage switches to one tick.
    driver.context.update(|window, cx| {
        draw_group_hover(&driver.view, OPENED_SECOND - 1, window, cx);
        let drawn = driver.view.read(cx);
        assert_eq!(
            drawn.incident_status().as_deref(),
            Some("CPU samples · 4 measured · 4 unavailable · Updating…")
        );
    });
    driver.context.run_until_parked();
    harness.teardown();
}

#[gpui::test]
fn inspecting_a_second_before_the_visible_minute_counts_that_second(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.collect_helper_alone(70);
    driver.show_range(crate::time_range::Range::Last(60));

    driver.select_second(OPENED_SECOND - 2);
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 2 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn inspecting_after_a_drag_counts_the_chosen_reading(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.drag_across(NAMED_CPU_PLOT, 0.25, 0.75);

    driver.select_second(OPENED_SECOND - 2);
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 2 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn the_selected_group_counts_only_cpu_samples_in_the_selected_interval(cx: &mut TestAppContext) {
    // Two workers miss a tick. Inspect one good second, then change to the single helper.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    let range = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 4 measured · 4 unavailable");

    harness
        .driver
        .hover_second_on(NAMED_CPU_PLOT, OPENED_SECOND - 2);
    let held = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 2 measured · 0 unavailable");
    harness.driver.leave_plot(NAMED_CPU_PLOT, PlotExit::Sidebar);
    harness.driver.name_group("helper");
    let helper = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 2 measured · 2 unavailable");

    assert!(range);
    assert!(held);
    assert!(helper);
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_reads_its_charts_and_the_app_s_at_the_hovered_second(
    cx: &mut TestAppContext,
) {
    // Goal: the charts of a named process group read the group at the hovered second and the
    // newest, and the App's charts below them read the whole App at the same second.
    // Method: open the Apps page over Example, name its worker group with the picker, read the
    // group's and the App's chart readings, hover the second before the newest on the group's
    // CPU chart and read them again, then leave for the sidebar and read them a third time.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    harness.driver.expect_readings(&NAMED_NEWEST_READINGS);

    harness
        .driver
        .hover_second_on(NAMED_CPU_PLOT, OPENED_SECOND - 2);

    harness.driver.expect_readings(&NAMED_HOVERED_READINGS);
    harness.driver.leave_plot(NAMED_CPU_PLOT, PlotExit::Sidebar);
    harness.driver.expect_readings(&NAMED_NEWEST_READINGS);
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_s_data_table_counts_the_seconds_it_read(cx: &mut TestAppContext) {
    // Goal: the Data table of a named group's chart says how many of the seconds it draws read
    // the group, so a second the recording missed counts as one without a reading.
    // Method: open the Apps page over Example, whose recording read the worker group at three
    // of the four seconds its CPU chart draws, name the group with the picker, open the CPU
    // chart's Data table and read its samples column.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.click("chart-data:live-process-group-cpu");

    assert!(harness.driver.reading_is_visible("Available samples"));
    assert!(harness.driver.reading_is_visible("3 / 4"));
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_stays_named_and_drawn_after_its_processes_exit(cx: &mut TestAppContext) {
    // Goal: a named group whose processes have all exited stays named, and its charts keep
    // drawing the seconds the group ran.
    // Method: open the Apps page over Example, name its worker group with the picker, append
    // two later seconds of a restarted collector in which only the helper runs, let the
    // clock pass them, and read the page's named group and its CPU chart's line.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.collect_helper_alone(2);

    assert_eq!(harness.driver.named_group().as_deref(), Some(WORKER_FILTER));
    let drawn = harness
        .driver
        .panel_reading("live-process-group-cpu", |panel| {
            panel.lines[0].values.clone()
        });
    assert!(drawn.contains(&Some(240.0)), "{drawn:?}");
    harness.teardown();
}

#[gpui::test]
fn the_process_group_picker_names_a_group_by_name(cx: &mut TestAppContext) {
    // Goal: the picker above the charts lists the App's groups by name and names the one a
    // person picks, as the prototype's does.
    // Method: open the Apps page over Example, read the picker, open it, pick the helper group,
    // and read the page's named group, the picker and whether its list stays open.
    let mut harness = open_example_groups(cx);
    assert!(
        harness
            .driver
            .reading_is_visible("process-group-picker:All process groups")
    );

    harness.driver.name_group("helper");

    assert_eq!(
        harness.driver.named_group().as_deref(),
        Some("hex:68656c706572")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("process-group-picker:helper")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("process-group-option:worker")
    );
    harness.teardown();
}

#[gpui::test]
fn every_process_group_in_the_picker_clears_the_named_group(cx: &mut TestAppContext) {
    // Goal: picking every group clears the named group, so the page draws its charts of every
    // group again in place of the named group's, and the App's charts stay.
    // Method: open the Apps page over Example, name its worker group with the picker, then pick
    // every group in the picker and read the page's named group and which charts it draws.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.click("process-group-picker");
    harness.driver.click("all-process-groups");

    assert_eq!(harness.driver.named_group(), None);
    assert!(!harness.driver.reading_is_visible(NAMED_CPU_PLOT));
    assert!(harness.driver.reading_is_visible(GROUPS_CPU_PLOT));
    assert!(harness.driver.reading_is_visible("live-app-cpu-plot"));
    harness.teardown();
}

#[gpui::test]
fn the_process_group_table_keeps_its_cells_in_the_order_of_its_columns(cx: &mut TestAppContext) {
    // Goal: a group's row of the process group table gives its idle wakeups before its
    // threads, on the row's own line, and gives no page-ins.
    // Method: open the Apps page over Example, whose worker group wakes 12 times a second, runs
    // 14 threads and pages in 8 pages a second at the newest second, and compare the bounds of
    // the worker row's cells.
    let mut harness = open_example_groups(cx);

    let row = harness.driver.chart_bounds(WORKER_ROW);
    let wakeups = harness.driver.chart_bounds("12.0");
    let threads = harness.driver.chart_bounds("14");

    assert_eq!(wakeups.center().y, row.center().y);
    assert_eq!(threads.center().y, row.center().y);
    assert!(wakeups.right() <= threads.left());
    assert!(!harness.driver.reading_is_visible("8 pages/s"));
    harness.teardown();
}

/// The plot of the named process group's CPU chart.
const NAMED_CPU_PLOT: &str = "live-process-group-cpu-plot";

/// The page's filter of the worker group.
const WORKER_FILTER: &str = "hex:776f726b6572";

/// The disk reading of the worker group's row of the process group table at the newest second.
const WORKER_ROW: &str = "executable-disk:hex:776f726b6572:50.0 MB/s";

/// The named worker group's readings and Example's CPU at the newest second.
const NAMED_NEWEST_READINGS: [&str; 5] = [
    "chart-reading:live-process-group-cpu:240%",
    "chart-reading:live-process-group-wakeups:12 /s",
    "chart-reading:live-process-group-pageins:8 pages/s",
    "chart-reading:live-process-group-threads:14 threads",
    "chart-reading:live-app-cpu:245%",
];

/// The named worker group's readings and Example's CPU the second before the newest.
const NAMED_HOVERED_READINGS: [&str; 5] = [
    "chart-reading:live-process-group-cpu:120%",
    "chart-reading:live-process-group-wakeups:6 /s",
    "chart-reading:live-process-group-pageins:4 pages/s",
    "chart-reading:live-process-group-threads:8 threads",
    "chart-reading:live-app-cpu:125%",
];

/// Draw one frame of the hover before a worker can publish its reply.
fn draw_group_hover(
    page: &gpui::Entity<crate::live_dashboard::LiveDashboard>,
    second: u64,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    page.update(cx, |page, cx| {
        page.hover_reading_target(
            NAMED_CPU_PLOT.into(),
            crate::live_hover::Target::of_second(second),
            std::time::Instant::now(),
            cx,
        );
    });
    window.refresh();
    window.draw(cx).clear(cx);
}

impl InputDriver {
    /// Names the App's group `name` with the picker above its charts, as a person does.
    fn name_group(&mut self, name: &str) {
        self.click("process-group-picker");
        let option: &'static str = Box::leak(format!("process-group-option:{name}").into());
        self.click(option);
    }

    /// The page's filter of the process group it names, none where it names none.
    fn named_group(&self) -> Option<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.request.executable.clone()
        })
    }

    fn expect_readings(&mut self, readings: &[&'static str]) {
        for reading in readings {
            assert!(self.reading_is_visible(reading), "{reading}");
        }
    }

    /// Appends `seconds` from the window's clock through a restarted collector, in which only
    /// Example's helper runs, and lets the clock pass them.
    fn collect_helper_alone(&mut self, seconds: u64) {
        let recording = Recording::open(&self.shown_recording()).unwrap();
        let mut appender = appender_start(&recording, [2; 16]);
        let mut second = Second::new();
        let mut helper = [0; PROCESS_READINGS];
        helper[USER_NS] = 50_000_000;
        helper[RESIDENT_BYTES] = 1 << 28;
        for tick in 0..seconds {
            tick_at(&mut second, self.clock_second.get() + tick, tick);
            second.processes.push(example_process(12, 1, helper));
            assert_eq!(appender.append(&second, example_program), Outcome::Written);
        }
        appender.close();
        self.pass_seconds(seconds);
    }
}
