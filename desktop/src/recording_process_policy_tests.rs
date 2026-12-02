use std::time::Duration;

use super::{Action, Policy};

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_new_policy_starts_the_process_at_once() {
    // Goal: opening the app starts the recording without a wait.
    // Method: step a new policy at its first moment.
    let mut policy = Policy::new();

    let action = policy.step(Duration::ZERO);

    assert_eq!(action, Action::Start);
}

#[test]
fn an_exit_starts_the_process_again_a_second_later() {
    // Goal: a recording process that exits is started again after a second.
    // Method: let a process run a minute and exit, then step just before and at a second on.
    let mut policy = running_since(Duration::ZERO);
    policy.exited(60 * SECOND, "exit status: 1");

    let early = policy.step(Duration::from_millis(60_999));
    let due = policy.step(61 * SECOND);

    assert_eq!(early, Action::None);
    assert_eq!(due, Action::Start);
}

#[test]
fn each_exit_in_a_row_doubles_the_wait_up_to_five_minutes() {
    // Goal: a process that keeps exiting is started ever less often, never less than every five
    // minutes.
    // Method: let eleven runs of a minute each exit, and measure each wait before the start.
    let mut policy = running_since(Duration::ZERO);
    let mut now = Duration::ZERO;
    let mut waits = Vec::new();

    for _exit in 0..11 {
        now += 60 * SECOND;
        policy.exited(now, "exit status: 1");
        let exited_at = now;
        now = started_when_due(&mut policy, now);
        waits.push(now.checked_sub(exited_at).unwrap().as_secs());
    }

    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
}

#[test]
fn a_run_longer_than_the_longest_wait_starts_the_waits_again_at_a_second() {
    // Goal: a process that recorded for a while and then exits is started again within a
    // second, however often it exited before.
    // Method: let three runs of a minute exit, then a run of six minutes, and step a second on.
    let mut policy = running_since(Duration::ZERO);
    let mut now = Duration::ZERO;
    for _exit in 0..3 {
        now += 60 * SECOND;
        policy.exited(now, "exit status: 1");
        now += 10 * SECOND;
        assert_eq!(policy.step(now), Action::Start);
        policy.started(now);
    }
    now += 6 * 60 * SECOND;
    policy.exited(now, "exit status: 1");

    let action = policy.step(now + SECOND);

    assert_eq!(action, Action::Start);
}

#[test]
fn three_exits_each_within_ten_seconds_of_their_start_stop_the_recording_with_its_reason() {
    // Goal: a process that cannot record is not started over and over, and the app says why,
    // in the process's own words.
    // Method: let three runs each exit five seconds after their start, the last having written
    // its reason, and read the status.
    let mut policy = quick_exits(3, "stopped: another recording process holds the lock");

    let status = policy.status();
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
    // Method: let two runs each exit five seconds after their start, and step a minute on.
    let mut policy = quick_exits(2, "stopped: the disk is full");

    let action = policy.step(Duration::from_secs(3_600));

    assert_eq!(action, Action::Start);
}

#[test]
fn an_exit_ten_seconds_or_more_after_its_start_ends_the_count_of_quick_exits() {
    // Goal: only exits in a row each within ten seconds of their start stop the recording.
    // Method: let two runs exit quickly, one exit after ten seconds, then two quick ones.
    let mut policy = running_since(Duration::ZERO);
    let mut now = Duration::ZERO;
    for run_seconds in [5, 5, 10, 5, 5] {
        now += run_seconds * SECOND;
        policy.exited(now, "exit status: 1");
        now = started_when_due(&mut policy, now);
    }

    let status = policy.status();

    assert_eq!(status, Some(("Starting the recording".to_owned(), false)));
}

#[test]
fn a_process_that_wrote_no_reason_stops_with_how_it_exited() {
    // Goal: a process that died before it could say why still leaves a reason on the screen.
    // Method: let two runs exit quickly with a reason, then a third killed without a line.
    let mut policy = quick_exits(2, "stopped: the disk is full");
    let now = started_when_due(&mut policy, Duration::from_secs(10));

    policy.exited(now + 5 * SECOND, "signal: 9 (SIGKILL)");

    assert_eq!(
        policy.status(),
        Some((
            "Recording stopped: the recording process exited with signal: 9 (SIGKILL)".to_owned(),
            true
        ))
    );
}

#[test]
fn a_process_that_paused_and_then_stopped_with_a_reason_shows_that_reason() {
    // Goal: the reason shown is the one the process gave for stopping, not for its pause.
    // Method: let three runs each pause, write a reason to stop, and exit quickly.
    let mut policy = running_since(Duration::ZERO);
    let mut now = Duration::ZERO;
    for exit in 0..3 {
        if exit > 0 {
            now = started_when_due(&mut policy, now);
        }
        policy.told("paused: the disk is full");
        policy.told("stopped: the seal thread ended");
        now += 5 * SECOND;
        policy.exited(now, "exit status: 1");
    }

    let status = policy.status();

    assert_eq!(
        status,
        Some(("Recording stopped: the seal thread ended".to_owned(), true))
    );
}

#[test]
fn a_reason_past_its_bound_is_cut_at_a_character() {
    // Goal: no line of the process grows what the app keeps past its bound, and a cut never
    // splits a character.
    // Method: let three runs exit quickly with a reason of 600 two-byte characters.
    let policy = quick_exits(3, &format!("stopped: {}", "é".repeat(600)));

    let status = policy.status();

    assert_eq!(
        status,
        Some((format!("Recording stopped: {}", "é".repeat(256)), true))
    );
}

#[test]
fn retry_starts_a_stopped_recording_at_once_with_the_count_cleared() {
    // Goal: the user can start a stopped recording again, and it gets three tries again.
    // Method: stop a recording by three quick exits, retry, and let two more runs exit quickly.
    let mut policy = quick_exits(3, "stopped: the data directory is refused");
    let now = Duration::from_secs(600);

    policy.retry(now);
    let action = policy.step(now);
    policy.started(now);
    policy.exited(now + 5 * SECOND, "exit status: 1");
    let retried_status = policy.status();

    assert_eq!(action, Action::Start);
    assert_eq!(
        retried_status,
        Some((
            "Recording restarts in 1 s: the recording process exited with exit status: 1"
                .to_owned(),
            false
        ))
    );
}

#[test]
fn a_process_that_says_it_records_shows_no_notice() {
    // Goal: a recording under way leaves the window as it is.
    // Method: let a started process write that it is recording, and read the status.
    let mut policy = running_since(Duration::ZERO);

    policy.told("recording");

    assert_eq!(policy.status(), None);
}

#[test]
fn a_full_disk_shows_the_recording_paused_until_the_process_says_it_records_again() {
    // Goal: the user sees that a full disk paused the recording, and the notice goes once it
    // resumes on its own.
    // Method: let a recording process write that it paused and then that it records.
    let mut policy = running_since(Duration::ZERO);
    policy.told("recording");

    policy.told("paused: the disk is full");
    let paused = policy.status();
    policy.told("recording");
    let resumed = policy.status();

    assert_eq!(
        paused,
        Some(("Recording paused: the disk is full".to_owned(), false))
    );
    assert_eq!(resumed, None);
}

#[test]
fn a_line_the_policy_does_not_know_changes_nothing() {
    // Goal: output the app does not understand never changes what it shows.
    // Method: let a recording process write a line of no known form.
    let mut policy = running_since(Duration::ZERO);
    policy.told("recording");

    policy.told("running 1 test");

    assert_eq!(policy.status(), None);
}

/// A policy whose process started at `now`.
fn running_since(now: Duration) -> Policy {
    let mut policy = Policy::new();
    assert_eq!(policy.step(now), Action::Start);
    policy.started(now);
    policy
}

/// A policy after `count` runs that each exited five seconds after their start, each having
/// written `line` before it exited, and each started again as soon as the policy asked.
fn quick_exits(count: u32, line: &str) -> Policy {
    let mut policy = running_since(Duration::ZERO);
    let mut now = Duration::ZERO;
    for exit in 0..count {
        if exit > 0 {
            now = started_when_due(&mut policy, now);
        }
        policy.told(line);
        now += 5 * SECOND;
        policy.exited(now, "exit status: 1");
    }
    policy
}

/// Steps the policy a second at a time from `now` until it asks for a start, starts the process
/// then, and gives that moment.
fn started_when_due(policy: &mut Policy, mut now: Duration) -> Duration {
    for _second in 0..600 {
        if policy.step(now) == Action::Start {
            policy.started(now);
            return now;
        }
        now += SECOND;
    }
    panic!("the policy asked for no start within ten minutes");
}
