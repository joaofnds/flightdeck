use std::time::Duration;

use collector::files::told::PROTOCOL;

use super::{Action, Policy};

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_new_policy_starts_the_process_at_once() {
    // Goal: opening the app starts the recording without a wait.
    // Method: step a new policy at its first moment.
    let policy = Policy::new();

    let action = policy.step(Duration::ZERO);

    assert_eq!(action, Action::Start);
}

#[test]
fn an_exit_starts_the_process_again_a_second_later() {
    // Goal: a recording process that exits is started again after a second.
    // Method: let a process run a minute and exit, then step just before and at a second on.
    let mut policy = running_since(Duration::ZERO);
    policy.exited(60 * SECOND, "exited with code 1");

    let early = policy.step(Duration::from_millis(60_999));
    let due = policy.step(61 * SECOND);

    assert_eq!(early, Action::None);
    assert_eq!(due, Action::Start);
}

#[test]
fn each_exit_in_a_row_doubles_the_wait_up_to_five_minutes() {
    // Goal: a process that keeps exiting is started ever less often, and waits never more than
    // five minutes between starts.
    // Method: let eleven runs of a minute each exit, and measure each wait before the start.
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    let mut waits = Vec::new();

    for _exit in 0..11 {
        let started = started_when_due(&mut policy, now);
        waits.push(started.checked_sub(now).unwrap().as_secs());
        now = started + 60 * SECOND;
        policy.exited(now, "exited with code 1");
    }

    assert_eq!(waits, [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 300]);
}

#[test]
fn a_run_of_the_longest_wait_starts_the_waits_again_at_a_second() {
    // Goal: a process that recorded for five minutes and then exits is started again within a
    // second, however often it exited before.
    // Method: let three runs of a minute exit, then a run of exactly five minutes, and step a
    // second on.
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for run_seconds in [60, 60, 60, 300] {
        now = started_when_due(&mut policy, now) + run_seconds * SECOND;
        policy.exited(now, "exited with code 1");
    }

    let action = policy.step(now + SECOND);

    assert_eq!(action, Action::Start);
}

#[test]
fn three_exits_each_within_ten_seconds_of_their_start_stop_the_recording_with_its_reason() {
    // Goal: a process that cannot record is not started over and over, and the app says why,
    // in the process's own words.
    // Method: let three runs each exit five seconds after their start, each having written its
    // reason, and read the status.
    let policy = quick_exits(3, "stopped: another recording process holds the lock");

    let status = policy.status(Duration::from_secs(3_600));
    let action = policy.step(Duration::from_secs(3_600));

    assert_eq!(
        status,
        Some((
            "Recording stopped: another recording process holds the lock".to_owned(),
            true
        ))
    );
    assert_eq!(action, Action::None);
}

#[test]
fn two_quick_exits_start_the_process_again() {
    // Goal: two quick exits are not yet a recording that cannot start.
    // Method: let two runs each exit five seconds after their start, and step an hour on.
    let policy = quick_exits(2, "stopped: the disk is full");

    let action = policy.step(Duration::from_secs(3_600));

    assert_eq!(action, Action::Start);
}

#[test]
fn an_exit_ten_seconds_or_more_after_its_start_ends_the_count_of_quick_exits() {
    // Goal: only exits in a row each within ten seconds of their start stop the recording.
    // Method: let two runs exit quickly, one exit after ten seconds, then two quick ones.
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for run_seconds in [5, 5, 10, 5, 5] {
        now = started_when_due(&mut policy, now) + run_seconds * SECOND;
        policy.exited(now, "exited with code 1");
    }

    let action = policy.step(now + 600 * SECOND);

    assert_eq!(action, Action::Start);
}

#[test]
fn a_process_that_wrote_no_reason_stops_with_how_it_exited() {
    // Goal: a process that died before it could say why still leaves a reason on the screen.
    // Method: let two runs exit quickly with a reason, then a third killed without a line.
    let mut policy = quick_exits(2, "stopped: the disk is full");
    let now = started_when_due(&mut policy, Duration::from_secs(10));

    policy.exited(now + 5 * SECOND, "ended on signal 9");

    assert_eq!(
        policy.status(now + 5 * SECOND),
        Some((
            "Recording stopped: the recording process ended on signal 9".to_owned(),
            true
        ))
    );
}

#[test]
fn a_process_that_paused_and_then_was_killed_stops_with_how_it_exited() {
    // Goal: a pause's reason is never shown as the reason a process stopped, since a process
    // killed while paused said nothing of why it stopped.
    // Method: let three runs each pause and then be killed five seconds after their start.
    let policy = quick_exits(3, "paused: the disk is full");

    let status = policy.status(Duration::from_secs(3_600));

    assert_eq!(
        status,
        Some((
            "Recording stopped: the recording process exited with code 1".to_owned(),
            true
        ))
    );
}

#[test]
fn a_reason_past_its_bound_is_cut_at_a_character() {
    // Goal: no line of the process grows what the app keeps past its bound, and a cut never
    // splits a character.
    // Method: let three runs exit quickly with a reason of 600 three-byte characters, so the
    // bound of 512 bytes falls inside a character.
    let policy = quick_exits(3, &format!("stopped: {}", "€".repeat(600)));

    let status = policy.status(Duration::from_secs(3_600));

    assert_eq!(
        status,
        Some((format!("Recording stopped: {}", "€".repeat(170)), true))
    );
}

#[test]
fn retry_starts_a_stopped_recording_at_once_with_three_tries_again() {
    // Goal: the user can start a stopped recording again, and it gets three tries again.
    // Method: stop a recording by three quick exits, retry, let two runs exit quickly, and step
    // when the third start is due.
    let mut policy = quick_exits(3, "stopped: the data directory is refused");
    let mut now = Duration::from_secs(600);

    policy.retry(now);
    let action = policy.step(now);
    for _exit in 0..2 {
        now = started_when_due(&mut policy, now) + 5 * SECOND;
        policy.exited(now, "exited with code 1");
    }
    let third = policy.step(now + 2 * SECOND);

    assert_eq!(action, Action::Start);
    assert_eq!(third, Action::Start);
}

#[test]
fn a_restart_counts_down_its_wait() {
    // Goal: the notice of a coming restart says how long is left, not how long the wait was.
    // Method: let a run of a minute exit twice in a row, so the wait is two seconds, and read
    // the status at the exit and a second after it.
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for _exit in 0..2 {
        now = started_when_due(&mut policy, now) + 60 * SECOND;
        policy.exited(now, "exited with code 1");
    }

    let at_exit = policy.status(now);
    let a_second_on = policy.status(now + SECOND);

    let reason = "the recording process exited with code 1";
    assert_eq!(
        at_exit,
        Some((format!("Recording restarts in 2 s: {reason}"), false))
    );
    assert_eq!(
        a_second_on,
        Some((format!("Recording restarts in 1 s: {reason}"), false))
    );
}

#[test]
fn a_restart_whose_wait_has_passed_shows_the_restart_under_way() {
    // Goal: once a restart is due, the notice says it is under way rather than "in 0 s", since
    // the window reads the status between the app's ticks, after the wait ends and before the
    // next tick starts the process.
    // Method: let a run of a minute exit, so the wait is a second, and read the status as the
    // wait ends and later, before any start.
    let mut policy = Policy::new();
    let now = started_when_due(&mut policy, Duration::ZERO) + 60 * SECOND;
    policy.exited(now, "exited with code 1");

    let as_due = policy.status(now + SECOND);
    let past_due = policy.status(now + 3 * SECOND / 2);

    let notice = "Restarting the recording: the recording process exited with code 1";
    assert_eq!(as_due, Some((notice.to_owned(), false)));
    assert_eq!(past_due, Some((notice.to_owned(), false)));
}

#[test]
fn a_recording_transition_cannot_hide_missing_progress() {
    // Send only a transition, wait out startup and then supply the first completed tick.
    let mut policy = running_since(Duration::ZERO);

    policy.told(Duration::ZERO, "recording");
    let stalled = policy.status(10 * SECOND);
    policy.told(11 * SECOND, "progress 1 recording 1 1 0 0 0 0 0 0 0");

    assert_eq!(
        stalled,
        Some(("Starting the recording: no readings for 10 s".into(), false))
    );
    assert_eq!(policy.status(11 * SECOND), None);
}

#[test]
fn a_process_that_says_nothing_for_ten_seconds_shows_that() {
    // Goal: a recording process that never says it records, such as a stuck one, does not
    // leave the window saying it is starting for ever.
    // Method: start a process that greets the app and says nothing more, and read the status
    // just before and at ten seconds.
    let policy = running_since(Duration::ZERO);

    let before = policy.status(Duration::from_millis(9_999));
    let at_ten = policy.status(10 * SECOND);

    assert_eq!(before, Some(("Starting the recording".to_owned(), false)));
    assert_eq!(
        at_ten,
        Some((
            "Starting the recording: no readings for 10 s".to_owned(),
            false
        ))
    );
}

#[test]
fn a_full_disk_shows_the_recording_paused_until_the_process_says_it_records_again() {
    // Goal: the user sees that a full disk paused the recording, and the notice goes once it
    // resumes on its own.
    // Method: let a recording process write that it paused and then that it records.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "progress 1 recording 1 1 0 0 0 0 0 0 0");

    policy.told(Duration::ZERO, "paused: the disk is full");
    let paused = policy.status(SECOND);
    policy.told(Duration::ZERO, "recording");
    let resumed = policy.status(SECOND);

    assert_eq!(
        paused,
        Some(("Recording paused: the disk is full".to_owned(), false))
    );
    assert_eq!(resumed, None);
}

#[test]
fn a_repaired_minute_clears_the_warning_without_resuming_a_pause() {
    // Goal: a repair clears the unsaved warning while the disk can still be full.
    // Method: repair during a pause, then resume without restarting the recording.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "progress 1 recording 1 1 0 0 0 0 0 0 0");
    policy.told(Duration::ZERO, "unsaved");
    assert!(policy.status(SECOND).is_some());
    policy.told(Duration::ZERO, "paused: the disk is full");

    policy.told(Duration::ZERO, "saved");
    let paused = policy.status(SECOND);
    policy.told(Duration::ZERO, "recording");

    assert_eq!(
        paused,
        Some(("Recording paused: the disk is full".to_owned(), false))
    );
    assert_eq!(policy.status(SECOND), None);
}

#[test]
fn an_unrepaired_minute_shows_until_exit_and_a_pause_comes_first() {
    // Goal: a resume alone cannot clear an unsaved warning.
    // Method: let a recording process write that a minute is unsaved, that it records, that it
    // paused and that it records again, then exit and start again.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "progress 1 recording 1 1 0 0 0 0 0 1 0");

    let unsaved = policy.status(SECOND);
    policy.told(Duration::ZERO, "paused: the disk is full");
    let paused = policy.status(SECOND);
    policy.told(Duration::ZERO, "recording");
    let resumed = policy.status(SECOND);
    policy.exited(60 * SECOND, "exited with code 1");
    let now = started_when_due(&mut policy, 60 * SECOND);
    policy.told(now, "progress 1 recording 1 1 0 0 0 0 0 0 0");
    let started_again = policy.status(now);

    let notice = "Recording, but a minute could not be saved. Flightdeck will try again.";
    assert_eq!(unsaved, Some((notice.to_owned(), false)));
    assert_eq!(
        paused,
        Some(("Recording paused: the disk is full".to_owned(), false))
    );
    assert_eq!(resumed, Some((notice.to_owned(), false)));
    assert_eq!(started_again, None);
}

#[test]
fn a_line_the_policy_does_not_know_changes_nothing() {
    // Goal: output the app does not understand never changes what it shows.
    // Method: let a recording process write a line of no known form.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "progress 1 recording 1 1 0 0 0 0 0 0 0");

    let action = policy.told(Duration::ZERO, "running 1 test");

    assert_eq!(action, Action::None);
    assert_eq!(policy.status(SECOND), None);
}

#[test]
fn a_process_of_another_build_is_ended_and_stops_the_recording_with_that_reason() {
    // Goal: a collector of another build, which speaks no protocol or another, is not started
    // over and over, and the user learns why.
    // Method: let a started process write `recording` first, end it as the policy asks, and
    // read the status.
    let mut policy = Policy::new();
    assert_eq!(policy.step(Duration::ZERO), Action::Start);
    policy.started(Duration::ZERO);

    let action = policy.told(Duration::ZERO, "recording");
    policy.exited(SECOND, "ended on signal 15");

    assert_eq!(action, Action::End);
    assert_eq!(
        policy.status(SECOND),
        Some((
            "Recording stopped: the recording process is of another build of Flightdeck: its \
             first line was \"recording\""
                .to_owned(),
            true
        ))
    );
}

#[test]
fn a_refused_process_stops_the_recording_at_its_first_exit() {
    // Goal: a recording process the app cannot follow is stopped with the reason at once, not
    // after three tries, since every try would be refused the same way.
    // Method: refuse a running process once, end it, and step a minute on.
    let mut policy = running_since(Duration::ZERO);

    policy.refuse("the app cannot read the recording process: a line is not text");
    policy.exited(SECOND, "ended on signal 15");
    let action = policy.step(60 * SECOND);

    assert_eq!(action, Action::None);
    assert_eq!(
        policy.status(60 * SECOND),
        Some((
            "Recording stopped: the app cannot read the recording process: a line is not text"
                .to_owned(),
            true
        ))
    );
}

/// A policy whose process started at `now` and named its protocol.
fn running_since(now: Duration) -> Policy {
    let mut policy = Policy::new();
    assert_eq!(policy.step(now), Action::Start);
    policy.started(now);
    assert_eq!(policy.told(now, PROTOCOL), Action::None);
    policy
}

/// A policy after `count` runs that each exited five seconds after their start, each having
/// named its protocol and written `line` before it exited, and each started as soon as the
/// policy asked.
fn quick_exits(count: u32, line: &str) -> Policy {
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for _exit in 0..count {
        now = started_when_due(&mut policy, now);
        assert_eq!(policy.told(now, line), Action::None);
        now += 5 * SECOND;
        policy.exited(now, "exited with code 1");
    }
    policy
}

/// Steps the policy a second at a time from `now` until it asks for a start, starts the process
/// then, lets it name its protocol, and gives that moment.
fn started_when_due(policy: &mut Policy, mut now: Duration) -> Duration {
    for _second in 0..600 {
        if policy.step(now) == Action::Start {
            policy.started(now);
            assert_eq!(policy.told(now, PROTOCOL), Action::None);
            return now;
        }
        now += SECOND;
    }
    panic!("the policy asked for no start within ten minutes");
}

#[test]
fn a_stalled_append_and_a_silent_recorder_warn_separately_and_recover() {
    // Goal: A healthy write stays quiet, but neither a blocked append nor silence looks healthy.
    // Method: Stop the reports at each stage, step across six seconds and resume.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "recording");
    policy.told(Duration::ZERO, "progress 1 recording 1 1 1 0 0 0 0 0 0");
    policy.told(Duration::ZERO, "progress 1 writing 2 1 1 0 0 0 0 0 0");

    assert_eq!(policy.status(5 * SECOND), None);
    assert_eq!(
        policy.status(6 * SECOND),
        Some(("The disk has kept a reading waiting for 6 s".into(), false))
    );
    policy.told(7 * SECOND, "progress 1 recording 2 2 1 0 0 0 0 0 0");
    assert_eq!(policy.status(12 * SECOND), None);
    assert_eq!(
        policy.status(13 * SECOND),
        Some(("No new readings for 6 s".into(), false))
    );
}

#[test]
fn a_new_write_keeps_the_last_problem_until_the_next_result() {
    // Goal: The user sees the cause even across an in-flight write or a missed transition.
    // Method: Interleave progress reports with transitions, then recover with historical losses.
    for (fields, warning) in [
        ("gap 2 1 1 0 0 1 0 0 0", "The newest reading could not"),
        (
            "disk-full 2 1 1 0 0 1 0 0 0",
            "Recording paused: the disk is full",
        ),
        (
            "reserve 2 1 1 0 0 1 0 0 0",
            "Recording paused: the disk has too little room",
        ),
        (
            "backlog 2 1 1 0 0 1 0 0 0",
            "Recording paused: too many readings",
        ),
        (
            "checkpoint 2 1 1 0 0 1 0 0 0",
            "The newest readings may not",
        ),
        ("recording 2 2 1 0 0 1 0 1 0", "Recording, but a minute"),
        (
            "recording 2 2 1 0 0 1 0 0 1",
            "Network traffic could not be read",
        ),
    ] {
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, &format!("progress 1 {fields}"));
        let failed = policy.status(SECOND).unwrap();

        policy.told(SECOND, "recording");
        policy.told(2 * SECOND, "progress 1 writing 3 2 1 0 0 1 0 0 0");

        assert!(failed.0.starts_with(warning), "{failed:?}");
        assert_eq!(policy.status(2 * SECOND), Some(failed));
        policy.told(2 * SECOND, "progress 1 recording 3 3 2 0 0 1 0 0 0");
        assert_eq!(policy.status(2 * SECOND), None);
        assert_eq!(policy.progress().unwrap().lost_ticks, 1);
    }
}

#[test]
fn stale_and_malformed_reports_neither_clear_a_warning_nor_reset_its_clock() {
    // Goal: Replays and corrupt input cannot make a stuck recorder look healthy.
    // Method: Regress a counter, replay a sample, then let a fresh run start over.
    let mut policy = running_since(Duration::ZERO);
    let stopped = "progress 1 gap 9 8 7 6 0 1 2 0 0";
    policy.told(SECOND, stopped);
    let failed = policy.status(SECOND);

    for line in [
        "progress 1 recording 8 8 7 6 0 1 2 0 0",
        "progress 1 writing 10 7 7 6 0 1 2 0 0",
        "progress 1 recording 10 10 6 6 0 1 2 0 0",
        "progress 1 recording 10 10 7 5 0 1 2 0 0",
        "progress 1 recording 10 10 7 6 0 0 2 0 0",
        "progress 1 recording 10 10 7 6 0 1 1 0 0",
        "progress 1 recording 10",
        stopped,
    ] {
        policy.told(3 * SECOND, line);
        assert_eq!(policy.status(3 * SECOND), failed);
        assert_eq!(policy.progress().unwrap().sampled, 9);
    }

    assert!(
        policy
            .status(7 * SECOND)
            .unwrap()
            .0
            .starts_with("No new readings")
    );
    policy.exited(8 * SECOND, "ended on signal 9");
    let started = started_when_due(&mut policy, 8 * SECOND);
    assert_eq!(policy.progress(), None);
    policy.told(started, "progress 1 recording 1 1 0 0 0 0 0 0 0");
    assert_eq!(policy.status(started), None);
}

#[test]
fn the_watchdog_and_final_seal_can_update_a_tick_without_moving_its_clock() {
    // Goal: An overdue checkpoint and later confirmation both reach the app.
    // Method: Let the watchdog report between a write and failure on the same tick.
    let mut policy = running_since(Duration::ZERO);
    policy.told(SECOND, "progress 1 writing 7 6 5 4 1000 0 0 0 0");
    policy.told(2 * SECOND, "paused: recording checkpoint overdue");
    policy.told(2 * SECOND, "recording");

    assert_eq!(
        policy.status(5 * SECOND),
        Some((
            "Recording paused: recording checkpoint overdue".into(),
            false
        ))
    );
    policy.told(6 * SECOND, "progress 1 checkpoint 7 7 5 4 1000 0 0 0 0");
    assert!(
        policy
            .status(6 * SECOND)
            .unwrap()
            .0
            .starts_with("The newest readings may not")
    );
    policy.told(8 * SECOND, "progress 1 checkpoint 7 7 7 7 0 0 0 0 0");

    assert_eq!(policy.progress().unwrap().sealed, 7);
    assert_eq!(policy.progress().unwrap().durable, 7);
    assert!(
        policy
            .status(12 * SECOND)
            .unwrap()
            .0
            .starts_with("No new readings")
    );
}

#[test]
fn a_pause_or_unsaved_line_survives_a_missing_report() {
    // Goal: An independent transition still warns if the accompanying snapshot never arrives.
    // Method: Drop a pause snapshot, resume during a scan failure and clear one fault at a time.
    let mut policy = running_since(Duration::ZERO);
    policy.told(SECOND, "progress 1 recording 1 1 1 1 0 0 0 0 0");
    policy.told(2 * SECOND, "progress 1 writing 2 1 1 1 0 0 0 0 0");
    policy.told(2 * SECOND, "paused: the disk is full");
    policy.told(2 * SECOND, "unsaved");

    assert_eq!(
        policy.status(2 * SECOND),
        Some(("Recording paused: the disk is full".to_owned(), false))
    );
    policy.told(3 * SECOND, "recording");
    assert!(policy.status(3 * SECOND).unwrap().0.contains("try again"));
    policy.told(3 * SECOND, "progress 1 recording 3 3 1 1 0 1 0 1 1");
    let both = policy.status(3 * SECOND).unwrap().0;
    assert!(both.contains("Network traffic could not be read"));
    assert!(both.contains("try again"));
    policy.told(3 * SECOND, "saved");
    assert!(!policy.status(3 * SECOND).unwrap().0.contains("try again"));
    policy.told(4 * SECOND, "progress 1 recording 4 4 3 1 0 1 0 0 0");
    assert_eq!(policy.status(4 * SECOND), None);
}

#[test]
fn new_samples_do_not_hide_a_writer_that_never_advances() {
    // Goal: Successful sampling alone cannot keep an append stall from surfacing.
    // Method: Deliver only write starts and one impossible success, then catch up.
    let mut policy = running_since(Duration::ZERO);
    policy.told(SECOND, "progress 1 recording 1 1 1 1 0 0 0 0 0");
    for tick in 2..=8 {
        policy.told(
            tick * SECOND,
            &format!("progress 1 writing {tick} 1 1 1 0 0 0 0 0"),
        );
    }

    policy.told(8 * SECOND, "progress 1 recording 8 1 1 1 0 0 0 0 0");

    assert!(
        policy
            .status(8 * SECOND)
            .unwrap()
            .0
            .starts_with("The disk has kept a reading waiting")
    );
    policy.told(9 * SECOND, "progress 1 recording 9 9 8 1 0 7 0 0 0");
    assert_eq!(policy.status(9 * SECOND), None);
}

#[test]
fn cleanup_warnings_survive_recording_progress_and_clear_on_a_successful_pass() {
    // Goal: Clean samples and damaged cleanup reports cannot make an overdue cleanup look done.
    // A pass with files still to delete goes on by itself, so only Settings tells of it.
    // Method: Interleave a failure, a partial pass, a known backlog and a successful pass.
    let mut policy = running_since(Duration::ZERO);
    policy.told(Duration::ZERO, "recording");
    policy.told(Duration::ZERO, "cleanup 1 4 2 1 1");
    policy.told(SECOND, "progress 1 recording 1 1 1 1 0 0 0 0 0");
    policy.told(SECOND, "cleanup 1 0 0 0");

    assert_eq!(
        policy.status(SECOND),
        Some((
            "Old readings could not be deleted. Flightdeck will try again.".into(),
            false
        ))
    );
    for report in ["cleanup 1 0 0 1 0", "cleanup 1 0 3 0 0"] {
        policy.told(SECOND, report);
        assert_eq!(policy.status(SECOND), None);
    }
    policy.told(SECOND, "cleanup 1 3 0 0 0");
    assert_eq!(policy.status(SECOND), None);
}

#[test]
fn cleanup_reports_do_not_mask_a_recording_stall() {
    // Goal: The user sees both faults and each clears only on its own recovery.
    // Method: Deliver only cleanup reports for six seconds after a sample.
    let mut policy = running_since(Duration::ZERO);
    policy.told(SECOND, "progress 1 recording 1 1 1 1 0 0 0 0 0");
    policy.told(7 * SECOND, "cleanup 1 0 0 1 1");

    let combined = policy.status(7 * SECOND).unwrap().0;

    assert_eq!(
        combined,
        "No new readings for 6 s\nOld readings could not be deleted. Flightdeck will try again."
    );
    policy.told(7 * SECOND, "cleanup 1 0 0 0 0");
    assert_eq!(
        policy.status(7 * SECOND),
        Some(("No new readings for 6 s".into(), false))
    );
}

#[test]
fn a_restarted_recorder_has_no_cleanup_result_until_its_own_first_pass() {
    // Goal: Never present an earlier run's backlog after a restart.
    // Method: Restart after an incomplete scan and receive only a recording progress report.
    let mut policy = running_since(Duration::ZERO);
    policy.told(SECOND, "cleanup 1 4 2 1 0");
    assert_eq!(policy.cleanup().unwrap().remaining, 2);

    policy.exited(SECOND, "exited with code 1");
    let now = started_when_due(&mut policy, SECOND);
    policy.told(now, "progress 1 recording 1 1 1 1 0 0 0 0 0");

    assert_eq!(policy.cleanup(), None);
    assert_eq!(policy.status(now), None);
}

#[test]
fn a_start_after_an_exit_keeps_saying_why_until_the_first_reading() {
    // Goal: what the user reads of a recording that exits over and over neither blinks at each
    // start nor hides why it restarts.
    // Method: let a run of a minute exit, start the next one and give it its first reading.
    let mut policy = Policy::new();
    let now = started_when_due(&mut policy, Duration::ZERO) + 60 * SECOND;
    policy.exited(now, "exited with code 1");

    let started = started_when_due(&mut policy, now);
    let starting = policy.status(started);
    policy.told(started, "recording");
    let announced = policy.status(started);
    policy.told(started + SECOND, "progress 1 recording 1 1 0 0 0 0 0 0 0");

    let notice = "Restarting the recording: the recording process exited with code 1";
    assert_eq!(starting, Some((notice.to_owned(), false)));
    assert_eq!(announced, starting);
    assert_eq!(policy.status(started + SECOND), None);
}

/// Goal: the menu bar marks a recording that lacks readings or cannot save them, and none that goes
/// on.
/// Method: bring a recording into each state and ask whether it fails there.
mod a_recording_that_fails {
    use super::*;

    const GOES_ON: &str = "progress 1 recording 1 1 0 0 0 0 0 0 0";

    /// Whether a recording that had one reading saved fails once it wrote `line`.
    fn fails_after(line: &str) -> bool {
        let mut policy = running_since(Duration::ZERO);
        policy.told(Duration::ZERO, GOES_ON);
        assert!(!policy.failing(Duration::ZERO));
        policy.told(SECOND, line);
        policy.failing(SECOND)
    }

    #[test]
    fn stopped_after_three_quick_exits() {
        assert!(quick_exits(3, "stopped: the disk is full").failing(3_600 * SECOND));
    }

    #[test]
    fn waits_to_restart_and_starts_again() {
        let mut policy = Policy::new();
        let now = started_when_due(&mut policy, Duration::ZERO) + 60 * SECOND;
        policy.exited(now, "exited with code 1");
        assert!(policy.failing(now));

        let started = started_when_due(&mut policy, now);
        assert!(policy.failing(started));

        policy.told(started, GOES_ON);
        assert!(!policy.failing(started));
    }

    #[test]
    fn paused_before_and_after_its_first_reading() {
        let mut policy = running_since(Duration::ZERO);
        policy.told(Duration::ZERO, "paused: the disk is full");
        assert!(policy.failing(Duration::ZERO));

        assert!(fails_after("paused: the disk is full"));
    }

    #[test]
    fn stalled_for_six_seconds() {
        let mut policy = running_since(Duration::ZERO);
        policy.told(Duration::ZERO, GOES_ON);

        assert!(!policy.failing(Duration::from_millis(5_999)));
        assert!(policy.failing(6 * SECOND));

        policy.told(7 * SECOND, "progress 1 recording 2 2 0 0 0 0 0 0 0");
        assert!(!policy.failing(7 * SECOND));
    }

    #[test]
    fn silent_for_ten_seconds_from_its_start() {
        let policy = running_since(Duration::ZERO);

        assert!(!policy.failing(Duration::from_millis(9_999)));
        assert!(policy.failing(10 * SECOND));
    }

    #[test]
    fn cannot_save_a_reading() {
        assert!(fails_after("progress 1 gap 2 1 1 0 0 0 0 0 0"));
    }

    #[test]
    fn has_a_full_disk() {
        assert!(fails_after("progress 1 disk-full 2 1 1 0 0 0 0 0 0"));
    }

    #[test]
    fn has_too_little_room() {
        assert!(fails_after("progress 1 reserve 2 1 1 0 0 0 0 0 0"));
    }

    #[test]
    fn falls_behind() {
        assert!(fails_after("progress 1 backlog 2 1 1 0 0 0 0 0 0"));
    }

    #[test]
    fn cannot_make_its_readings_last() {
        assert!(fails_after("progress 1 checkpoint 2 1 1 0 0 0 0 0 0"));
    }

    #[test]
    fn cannot_save_a_minute() {
        assert!(fails_after("unsaved"));
    }

    #[test]
    fn is_not_one_that_starts() {
        assert!(!Policy::new().failing(Duration::ZERO));
        let mut retried = quick_exits(3, "stopped: the disk is full");
        retried.retry(3_600 * SECOND);
        assert!(!retried.failing(3_600 * SECOND));
    }

    #[test]
    fn is_not_one_without_its_network_readings() {
        assert!(warns_and_goes_on("progress 1 recording 2 2 0 0 0 0 0 0 1"));
    }

    #[test]
    fn is_not_one_that_cannot_delete_old_readings() {
        assert!(warns_and_goes_on("cleanup 1 0 0 0 1"));
    }

    /// Whether a recording that wrote `line` has something to tell the user and does not fail.
    fn warns_and_goes_on(line: &str) -> bool {
        let mut policy = running_since(Duration::ZERO);
        policy.told(Duration::ZERO, GOES_ON);
        policy.told(SECOND, line);
        policy.status(SECOND).is_some() && !policy.failing(SECOND)
    }
}

mod the_last_seconds {
    use recording_files::lines::Line;

    use super::*;

    /// Eighteen cores of which four and a half worked, and nothing else read.
    const READ: &str = "readings 1 7 1796119200 4.5e2 2.5e1 1.8e1 - - - - - - - - - - - - -";

    #[test]
    fn stand_for_the_mac_while_the_process_tells_of_them() {
        // Goal: the menu bar shows what the recorder read, without reading its files.
        // Method: tell of one second and ask for it five seconds on.
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, READ);

        let recent = policy.recent(6 * SECOND).unwrap();

        assert_eq!(recent.mean(Line::CpuBusySum), Some(450.0));
    }

    #[test]
    fn hold_what_each_core_did() {
        // Goal: the menu bar shows each core without reading the files.
        // Method: tell of one second as the recorder does, its cores after its readings.
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, READ);
        policy.told(SECOND, "cores 1 7 25 100");

        let recent = policy.recent(SECOND).unwrap();

        assert_eq!(recent.cores(), [Some(0.25), Some(1.0)]);
    }

    #[test]
    fn hold_what_the_apps_did() {
        // Goal: the menu bar draws the Apps without reading the files.
        // Method: tell of one second as the recorder does, its Apps after its readings.
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, READ);
        policy.told(SECOND, "apps 1 7 1000000000 1 5 00000000000000ab:900");

        let told = policy.recent(SECOND).unwrap().last(7, 1);

        assert_eq!(told[0].apps.others_ns, 5);
        assert_eq!(told[0].apps.apps.len(), 1);
    }

    #[test]
    fn stand_for_nothing_once_the_process_falls_silent() {
        // Goal: the menu bar never shows an old second as now.
        // Method: tell of one second and ask for it more than five seconds on.
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, READ);

        assert_eq!(policy.recent(7 * SECOND), None);
    }

    #[test]
    fn end_with_the_process_that_told_of_them() {
        // Goal: a recording that stopped leaves no reading that looks live.
        // Method: tell of one second and let the process exit within it.
        let mut policy = running_since(Duration::ZERO);
        policy.told(SECOND, READ);
        policy.exited(SECOND, "exited with code 1");

        assert_eq!(policy.recent(SECOND), None);
    }
}
