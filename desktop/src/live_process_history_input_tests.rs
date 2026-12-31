//! The page of every process of a range, those that ended too, opened from the table of Apps.
use gpui::TestAppContext;
use model::programs::Program;
use recording_files::exit::{
    ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPU, FinalCPUUnavailable, Image,
};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Attribution, EventKind, ExitNoticed, PROCESS_READINGS, ProcessIdentity, Second, SecondEvent,
    SecondProcess, USER_NS, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND};
use crate::chart_axes::{clock, clock_dated};
use crate::live_board_bar::today_or;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

const PROCESSES: &str = "board-lists:Processes";

/// Opens the search from the row that ends the table's list of every process.
pub(super) fn open_search(driver: &mut InputDriver) {
    driver.click(PROCESSES);
    driver.click("board-search");
}

/// Opens the card of the result `member` with Details, which its row shows under the pointer.
fn open_card(driver: &mut InputDriver, member: &str) {
    let row = format!("process-member:{member}").leak();
    let bounds = driver.context.debug_bounds(row).expect(row);
    let keys = gpui::Modifiers::none();
    driver
        .context
        .simulate_mouse_move(bounds.center(), None, keys);
    driver.context.run_until_parked();
    driver.click(format!("process-details:{member}").leak());
}

#[gpui::test]
fn the_keyboard_alone_opens_the_card_of_a_result(cx: &mut TestAppContext) {
    // Goal: what a pointer finds on a row is there for whoever uses none.
    // Method: go on by Tab from the search field to the first row and to its Details, and press it.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);

    driver.context.simulate_keystrokes("tab tab enter");
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    driver
        .context
        .simulate_event(gpui::KeyUpEvent { keystroke });
    driver.context.run_until_parked();

    assert!(driver.context.debug_bounds("Show in graphs").is_some());
}

#[gpui::test]
fn a_press_on_a_result_draws_its_process_alone_in_the_graphs(cx: &mut TestAppContext) {
    // Goal: a process found in the search is followed through the graphs, by a press on its row
    // and by Enter in the search field, and its card leads there too.
    // Method: from the search press the row of one of two processes, then search for the other
    // and press Enter, then open the card of the first and press Show in graphs.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    let singled = |driver: &InputDriver| {
        driver.view.read_with(&driver.context, |page, _| {
            assert!(!page.inspecting_processes());
            let (kind, key) = page.board_singled().unwrap();
            let process = recording_files::read::OwnerProcess::of(*kind, key).unwrap();
            (process.pid, process.executable_name.to_vec())
        })
    };

    open_search(driver);
    driver.click("process-member:worker:10:1:10");
    let pressed = singled(driver);
    driver
        .view
        .update_in(&mut driver.context, |page, window, cx| {
            page.search_processes("helper", window, cx);
        });
    driver.context.run_until_parked();
    driver.context.simulate_keystrokes("enter");
    driver.context.run_until_parked();
    let entered = singled(driver);
    open_search(driver);
    open_card(driver, "worker:10:1:10");
    driver.click("Show in graphs");
    let shown = singled(driver);

    assert_eq!(pressed, (10, b"worker".to_vec()));
    assert_eq!(entered.1, b"helper");
    assert_eq!(shown, pressed);
    harness.teardown();
}

#[gpui::test]
fn a_tick_checks_process_retention_in_the_background(cx: &mut TestAppContext) {
    // Leave the search before the executor runs the tick's retention check.
    // A late answer must release the worker without restoring the search.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);

    driver.context.update(|window, cx| {
        driver.view.update(cx, LiveDashboard::tick);
        assert!(driver.view.read(cx).inspecting_processes());
        driver
            .view
            .update(cx, |page, cx| page.process_back(window, cx));
    });
    driver.context.run_until_parked();

    driver.view.read_with(&driver.context, |page, _| {
        assert!(!page.inspecting_processes());
    });
    harness.teardown();
}

#[gpui::test]
fn a_process_search_started_during_an_open_keeps_its_recording(cx: &mut TestAppContext) {
    // Open the processes from the table while an empty recording opens.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    let opened = InputHarness::recording();
    Recording::open(&opened).unwrap();

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.begin_recording(opened, cx).detach();
            page.find_every_process(None, window, cx);
        });
    });
    driver.context.run_until_parked();

    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    harness.teardown();
}

#[gpui::test]
fn back_to_the_dashboard_draws_before_the_new_readings_arrive(cx: &mut TestAppContext) {
    // Collect two seconds during the search. Draw Back before the executor
    // can run, then let the refresh replace the previous chart.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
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
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);

    driver.context.update(|_, cx| {
        driver.view.update(cx, |page, cx| {
            page.process_retry(cx);
            page.tick(cx);
        });
    });
    driver.context.run_until_parked();

    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    harness.teardown();
}

#[gpui::test]
fn a_search_reopened_before_the_last_one_answered_lists_its_processes(cx: &mut TestAppContext) {
    // Goal: leaving the search and coming back at once never leaves it empty.
    // Method: open the search, leave it and open it again before its read can answer.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.find_every_process(None, window, cx);
            page.process_back(window, cx);
            page.find_every_process(None, window, cx);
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
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    open_card(driver, "worker:10:1:10");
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
    driver.expect_readings(&["The recording no longer gives this process."]);
    harness.teardown();
}

#[gpui::test]
fn a_list_of_processes_stays_while_older_seconds_expire(cx: &mut TestAppContext) {
    // Goal: the list never blinks away, and never scrolls back to its top, as the recording
    // deletes seconds older than those searched.
    // Method: list the example's processes, delete nothing they ran in, then delete their first
    // seconds, and see which of the two ticks replaces the list.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    let listed = driver
        .view
        .read_with(&driver.context, |page, _| page.processes_listed_test());
    let listed = listed.unwrap();
    assert!(listed.upgrade().is_some());

    keep_examples_from(driver, 1);
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();
    let kept = listed.upgrade().is_some();
    keep_examples_from(driver, 3);
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();

    assert!(kept);
    assert!(listed.upgrade().is_none());
    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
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
fn the_page_keeps_both_workers_after_the_last_second_they_ran(cx: &mut TestAppContext) {
    // Replace both workers with a helper, then find the workers in the range and inspect one by
    // PID without returning to an old tick.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    driver.collect_helper_alone(2);

    open_search(driver);
    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    assert!(driver.reading_is_visible("process-member:worker:11:1:11"));

    driver.context.simulate_input("11");
    driver.context.run_until_parked();
    assert!(!driver.reading_is_visible("process-member:worker:10:1:10"));
    open_card(driver, "worker:11:1:11");
    assert!(driver.reading_is_visible("process-detail:worker:11:1:11"));
    assert!(driver.reading_is_visible("process-coverage:2:2"));
    harness.teardown();
}

/// Example's worker for program 0, and the App Editor for any other.
fn worker_of_editor(program: u32) -> Program<'static> {
    if program == 0 {
        return example_program(0);
    }
    Program {
        executable_name: b"Editor",
        app_path: Some(b"/Applications/Editor.app"),
    }
}

#[gpui::test]
fn the_card_of_a_process_names_what_started_it(cx: &mut TestAppContext) {
    // Goal: a process picked from many of one name, such as a compiler's, says whom it ran for,
    // over a range and at a held second alike.
    // Method: open the card of a worker that Editor started, then hold a second and open it again.
    let path = InputHarness::recording();
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let mut second = Second::new();
    for tick in 0..3 {
        tick_at(&mut second, OPENED_SECOND - 3 + tick, tick);
        second.processes.push(example_process(10, 0, busy(10)));
        second.starters.push(1);
        let outcome = appender.append(&second, worker_of_editor);
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let mut harness = InputHarness::open_over(cx, "apps-dashboard", path);
    let driver = &mut harness.driver;

    open_search(driver);
    open_card(driver, "worker:10:1:10");
    let over_range = driver.reading_is_visible("process-started:Editor");
    driver.press("escape");
    driver.press("escape");
    let held = crate::live_hover::Target::of_name(recording_files::read::ReadingName {
        wall_second: OPENED_SECOND - 2,
        run: [1; 16],
        part: 0,
        tick: 1,
    });
    driver.view.update(&mut driver.context, |page, cx| {
        page.pin_target(held, cx);
    });
    driver.context.run_until_parked();
    open_search(driver);
    open_card(driver, "worker:10:1:10");
    let at_second = driver.reading_is_visible("process-started:Editor");

    assert!(over_range);
    assert!(at_second);
    harness.teardown();
}

#[gpui::test]
fn a_new_search_includes_a_program_change_since_the_previous_list(cx: &mut TestAppContext) {
    // The same creation exits as a helper after the worker list is on screen.
    // The card reads the exit beside a list that stays as it was, and typing the PID again
    // searches the recording again.
    use recording_files::second::{EventKind, ExitNoticed, SecondEvent};
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    let recording = Recording::open(&driver.shown_recording()).unwrap();
    open_search(driver);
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

    open_card(driver, "worker:10:1:10");
    let today = today_or(OPENED_SECOND);
    let first = clock_dated(OPENED_SECOND - 5, today, true);
    let last = clock(OPENED_SECOND - 1, true);
    driver.expect_readings(&[
        "process-detail:worker:10:1:10",
        format!("process-seen:{first} – {last}, then exited").leak(),
    ]);
    driver.click("Close");
    assert!(!driver.reading_is_visible("process-detail:worker:10:1:10"));
    assert!(!driver.reading_is_visible("process-member:helper:10:1:10"));
    driver.context.simulate_keystrokes("backspace");
    driver.context.simulate_input("0");
    driver.context.run_until_parked();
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
    let path = InputHarness::recording();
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
    let mut harness = InputHarness::open_over(cx, "apps-dashboard", path);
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

    open_search(driver);
    assert!(driver.reading_is_visible("process-member:worker:10:1:10"));
    assert!(!driver.reading_is_visible("process-member:helper:12:1:12"));
    driver.click("Whole range");
    assert!(driver.reading_is_visible("process-member:helper:12:1:12"));
    open_card(driver, "worker:10:1:17");
    assert!(driver.reading_is_visible("process-detail:worker:10:1:17"));
    driver.press("escape");
    assert!(!driver.reading_is_visible("process-detail:worker:10:1:17"));
    assert!(driver.reading_is_visible("process-member:worker:10:1:17"));
    driver.press("escape");
    assert!(driver.reading_is_visible(PROCESSES));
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
        "process-seen:Only as it exited",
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
        "process-time:–",
    ]);
    assert!(!harness.driver.reading_is_visible(MINIMUM_REASON));
    assert!(
        !harness
            .driver
            .reading_is_visible("process-total:Unavailable")
    );
    harness.teardown();
}

const MINIMUM_REASON: &str = "process-total-reason:Last measured before exit · no verified total";
const WORKER_START_AWAKE_NS: u64 = 1_100_000_000;

/// Records a worker that exited between samples with `cpu` as its final CPU, then opens
/// the recording, searches for it by name and selects it.
fn inspect_exited_worker(cx: &mut TestAppContext, cpu: ExitCPU) -> InputHarness {
    // A failed final usage read also leaves the exit clock unread.
    let exit_awake_ns = match cpu {
        ExitCPU::Verified(_) => Ok(1_900_000_000),
        ExitCPU::Minimum { .. } | ExitCPU::Unavailable(_) => Err(ExitTimeUnavailable::Unread),
    };
    let path = InputHarness::recording();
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
    let mut harness = InputHarness::open_over(cx, "apps-dashboard", path);
    let driver = &mut harness.driver;
    open_search(driver);
    driver.context.simulate_input("WORK");
    driver.context.run_until_parked();
    open_card(driver, "worker:42:1:42");
    harness
}

/// The App every process of the tests' recordings runs from.
const EXAMPLE_APP: &str = "/Applications/Example.app";

/// What each of Example's two workers took of a core in each of the five ticks of its recording,
/// from the fifth second before the window's clock to the newest, in percent. The recording
/// misses the second tick.
const WORKER_CPU_PERCENT: [Option<i64>; 5] = [Some(10), None, Some(10), Some(60), Some(120)];

/// Opens the Apps dashboard over Example's recording, tall enough to show its table.
pub(super) fn open_example(cx: &mut TestAppContext) -> InputHarness {
    let recording = InputHarness::recording();
    let mut appender = appender_start(&Recording::open(&recording).unwrap(), [1; 16]);
    let mut second = Second::new();
    for (tick, worker) in (0..).zip(WORKER_CPU_PERCENT) {
        let Some(worker) = worker else { continue };
        tick_at(&mut second, OPENED_SECOND - 5 + tick, tick);
        for (pid, program, percent) in [(10, 0, worker), (11, 0, worker), (12, 1, 5)] {
            second
                .processes
                .push(example_process(pid, program, busy(percent)));
        }
        assert_eq!(appender.append(&second, example_program), Outcome::Written);
    }
    appender.close();
    let mut harness = InputHarness::open_over(cx, "apps-dashboard", recording);
    harness.driver.resize_window(1536.0, 2400.0);
    harness
}

/// The readings of a process that took `percent` of a core.
fn busy(percent: i64) -> [i64; PROCESS_READINGS] {
    let mut readings = [0; PROCESS_READINGS];
    readings[USER_NS] = percent * 10_000_000;
    readings
}

/// Example's program `program`: its worker for 0 and its helper for any other.
fn example_program(program: u32) -> Program<'static> {
    let executable_name: &[u8] = match program {
        0 => b"worker",
        _ => b"helper",
    };
    Program {
        executable_name,
        app_path: Some(EXAMPLE_APP.as_bytes()),
    }
}

/// The process `pid` of Example's program `program`, attributed to Example, which read `values`
/// in the tick.
fn example_process(pid: i32, program: u32, values: [i64; PROCESS_READINGS]) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

impl InputDriver {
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
        for tick in 0..seconds {
            tick_at(&mut second, self.clock_second.get() + tick, tick);
            second.processes.push(example_process(12, 1, busy(5)));
            assert_eq!(appender.append(&second, example_program), Outcome::Written);
        }
        appender.close();
        self.pass_seconds(seconds);
    }
}
