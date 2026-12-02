use std::time::Duration;

use collector::files::channel::PROTOCOL;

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
    let policy = quick_exits(3, "stopped: the seal thread ended");

    let status = policy.status(Duration::from_secs(3_600));
    let action = policy.step(Duration::from_secs(3_600));

    assert_eq!(
        status,
        Some(("Recording stopped: the seal thread ended".to_owned(), true))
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
    let mut policy = quick_exits(3, "stopped: the seal thread ended");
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
fn a_process_that_says_it_records_shows_no_notice() {
    // Goal: a recording under way leaves the window as it is.
    // Method: let a started process write that it is recording, and read the status.
    let mut policy = running_since(Duration::ZERO);

    policy.served("recording");

    assert_eq!(policy.status(SECOND), None);
}

#[test]
fn a_process_that_does_not_answer_for_ten_seconds_shows_that() {
    // Goal: a recording process that never serves its channel, such as a stuck one, does not
    // leave the window saying it is starting for ever.
    // Method: start a process that nothing connects to, and read the status just before and at
    // ten seconds.
    let mut policy = Policy::new();
    assert_eq!(policy.step(Duration::ZERO), Action::Start);
    policy.started(Duration::ZERO);

    let before = policy.status(Duration::from_millis(9_999));
    let at_ten = policy.status(10 * SECOND);

    assert_eq!(before, Some(("Starting the recording".to_owned(), false)));
    assert_eq!(
        at_ten,
        Some((
            "Starting the recording: the recording process has not answered for 10 s".to_owned(),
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
    policy.served("recording");

    policy.served("paused: the disk is full");
    let paused = policy.status(SECOND);
    policy.served("recording");
    let resumed = policy.status(SECOND);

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
    policy.served("recording");

    let action = policy.served("running 1 test");

    assert_eq!(action, Action::None);
    assert_eq!(policy.status(SECOND), None);
}

#[test]
fn a_process_of_another_build_is_ended_and_stops_the_recording_with_that_reason() {
    // Goal: a collector of another build, which speaks no protocol or another, is not started
    // over and over, and the user learns why.
    // Method: let a started process serve `recording` first, end it as the policy asks, and
    // read the status.
    let mut policy = Policy::new();
    assert_eq!(policy.step(Duration::ZERO), Action::Start);
    policy.started(Duration::ZERO);
    policy.connected(Duration::ZERO);

    let action = policy.served("recording");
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

#[test]
fn a_process_whose_end_reaches_the_app_before_its_exit_stops_with_its_reason() {
    // Goal: the reason a process served last is the reason shown, whether the app sees the
    // channel end or the exit first.
    // Method: let three runs serve why they stop, end their channel, then exit quickly.
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for _exit in 0..3 {
        now = started_when_due(&mut policy, now);
        assert_eq!(
            policy.served("stopped: the state channel ended"),
            Action::None
        );
        now += 5 * SECOND;
        policy.disconnected(now);
        policy.exited(now, "exited with code 1");
    }

    let status = policy.status(now);

    assert_eq!(
        status,
        Some((
            "Recording stopped: the state channel ended".to_owned(),
            true
        ))
    );
}

#[test]
fn a_process_whose_channel_ends_is_not_started_again_before_it_exits() {
    // Goal: the app never starts a second process beside its own, which would only find the
    // first serving.
    // Method: end the channel of the app's own running process, and step a minute on.
    let mut policy = running_since(Duration::ZERO);
    policy.served("recording");

    policy.disconnected(SECOND);
    let action = policy.step(60 * SECOND);

    assert_eq!(action, Action::None);
    assert_eq!(
        policy.status(60 * SECOND),
        Some((
            "Starting the recording: the recording process has not answered for 60 s".to_owned(),
            false
        ))
    );
}

#[test]
fn a_process_followed_again_after_its_channel_ended_shows_its_state() {
    // Goal: an app that lost its connection to its own process, which let it go for falling
    // behind, follows it again.
    // Method: end the channel of the app's own running process, connect again and read.
    let mut policy = running_since(Duration::ZERO);
    policy.disconnected(SECOND);

    policy.connected(2 * SECOND);
    policy.served(PROTOCOL);
    policy.served("recording");

    assert_eq!(policy.status(2 * SECOND), None);
}

mod when_the_start_is_refused {
    use super::*;

    #[test]
    fn a_refused_start_shows_the_recording_stopped_with_a_retry() {
        // Goal: the user learns why the recording does not run and can try again, while the
        // process that was refused goes on serving.
        // Method: let a started process serve a refusal, and read the status a minute on.
        let mut policy = running_since(Duration::ZERO);

        policy.served("refused: the data directory is refused");

        assert_eq!(
            policy.status(60 * SECOND),
            Some((
                "Recording stopped: the data directory is refused".to_owned(),
                true
            ))
        );
        assert_eq!(policy.step(60 * SECOND), Action::None);
    }

    #[test]
    fn retry_asks_the_refused_process_to_start_again() {
        // Goal: Retry reaches the process that serves the refusal rather than start another.
        // Method: retry while a process serves a refusal.
        let mut policy = running_since(Duration::ZERO);
        policy.served("refused: another recording process holds the lock");

        let action = policy.retry(SECOND);

        assert_eq!(action, Action::Retry);
    }

    #[test]
    fn retry_of_a_recording_under_way_does_nothing() {
        // Goal: a Retry left over from an earlier notice never disturbs a recording.
        // Method: retry while a process records.
        let mut policy = running_since(Duration::ZERO);
        policy.served("recording");

        let action = policy.retry(SECOND);

        assert_eq!(action, Action::None);
    }
}

mod when_another_process_serves {
    use super::*;

    #[test]
    fn the_app_follows_a_process_it_did_not_start() {
        // Goal: an app opened on a recording another app's process records shows that
        // process's state rather than start its own.
        // Method: connect a new policy before its first start, and read what the process
        // serves.
        let mut policy = Policy::new();

        policy.connected(Duration::ZERO);
        policy.served(PROTOCOL);
        policy.served("paused: the disk is full");

        assert_eq!(policy.step(Duration::ZERO), Action::None);
        assert_eq!(
            policy.status(Duration::ZERO),
            Some(("Recording paused: the disk is full".to_owned(), false))
        );
    }

    #[test]
    fn exits_as_served_elsewhere_never_stop_the_recording() {
        // Goal: only crashes stop the recording, and a process that found another serving is no
        // crash.
        // Method: let four starts in a row exit as served elsewhere at once, and step an hour on.
        let mut policy = Policy::new();
        let mut now = Duration::ZERO;
        for _exit in 0..4 {
            now = started_unfollowed_when_due(&mut policy, now);
            policy.served_elsewhere(now);
        }

        let action = policy.step(now + 3_600 * SECOND);

        assert_eq!(action, Action::Start);
    }

    #[test]
    fn exits_as_served_elsewhere_are_started_ever_less_often() {
        // Goal: a process that holds the channel and never answers does not make the app start
        // one process after another without a pause.
        // Method: let three starts in a row exit as served elsewhere, and measure the waits.
        let mut policy = Policy::new();
        let mut now = Duration::ZERO;
        let mut waits = Vec::new();

        for _exit in 0..4 {
            let started = started_unfollowed_when_due(&mut policy, now);
            waits.push(started.checked_sub(now).unwrap().as_secs());
            now = started;
            policy.served_elsewhere(now);
        }

        assert_eq!(waits, [0, 1, 2, 4]);
    }

    #[test]
    fn the_end_of_another_s_process_starts_the_app_s_own_at_once() {
        // Goal: once the process another app started ends, this app records in its place.
        // Method: follow a process the app did not start, end its channel, and step.
        let mut policy = Policy::new();
        policy.connected(Duration::ZERO);
        policy.served(PROTOCOL);
        policy.served("recording");

        policy.disconnected(60 * SECOND);

        assert_eq!(policy.step(60 * SECOND), Action::Start);
    }
}

/// A policy whose process started at `now`, and which follows it from then, the protocol read.
fn running_since(now: Duration) -> Policy {
    let mut policy = Policy::new();
    assert_eq!(policy.step(now), Action::Start);
    policy.started(now);
    policy.connected(now);
    assert_eq!(policy.served(PROTOCOL), Action::None);
    policy
}

/// A policy after `count` runs that each exited five seconds after their start, each having
/// served its protocol and `line` before it exited, and each started as soon as the policy
/// asked.
fn quick_exits(count: u32, line: &str) -> Policy {
    let mut policy = Policy::new();
    let mut now = Duration::ZERO;
    for _exit in 0..count {
        now = started_when_due(&mut policy, now);
        assert_eq!(policy.served(line), Action::None);
        now += 5 * SECOND;
        policy.exited(now, "exited with code 1");
    }
    policy
}

/// Steps the policy a second at a time from `now` until it asks for a start, starts the process
/// then, follows it as it serves its protocol, and gives that moment.
fn started_when_due(policy: &mut Policy, mut now: Duration) -> Duration {
    for _second in 0..600 {
        if policy.step(now) == Action::Start {
            policy.started(now);
            policy.connected(now);
            assert_eq!(policy.served(PROTOCOL), Action::None);
            return now;
        }
        now += SECOND;
    }
    panic!("the policy asked for no start within ten minutes");
}

/// Steps the policy a second at a time from `now` until it asks for a start, starts the process
/// then without following it, and gives that moment.
fn started_unfollowed_when_due(policy: &mut Policy, mut now: Duration) -> Duration {
    for _second in 0..600 {
        if policy.step(now) == Action::Start {
            policy.started(now);
            return now;
        }
        now += SECOND;
    }
    panic!("the policy asked for no start within ten minutes");
}
