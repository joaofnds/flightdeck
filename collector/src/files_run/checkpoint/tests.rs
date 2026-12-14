use std::io;
use std::sync::Mutex;

use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{AppenderStart, PASS_PERIOD_SECONDS, Recording, Run, Shared};
use recording_files::second::Second;

use super::{
    Appender, Checkpoint, CheckpointSync, LIMIT_NS, Outcome, State, Step, Synced, TICK_PERIOD_NS,
};

#[test]
fn every_wall_minute_offset_meets_the_allowance_even_if_the_builder_misses_two_passes() {
    // Goal: a part closing just after a pass cannot strand its first reading for two minutes.
    // Method: run the checkpoint clock alone for three minutes at every wall offset. Make
    // real appends and give each scheduled batch a second to finish. No seal can help.
    let mut run = Trial::new("offsets");
    for offset in 0..PASS_PERIOD_SECONDS {
        let mut state = State::new(&run.appender).unwrap();
        let mut next = 0;
        let mut syncing = None;
        for second in 0..180 {
            let now = second * TICK_PERIOD_NS;
            if now == next {
                if let Some(through) = syncing.take() {
                    state.confirmed(through, now, Ok(Synced::Full)).unwrap();
                }
                let mut batch = Checkpoint::new(&run.appender).unwrap();
                next = match state.next(now, &mut batch).unwrap() {
                    Step::Wait(duration) => now + u64::try_from(duration.as_nanos()).unwrap(),
                    Step::Sync(through) => {
                        for _ in 0..batch.file_count() {
                            state.progress.synced(CheckpointSync::File);
                        }
                        state.progress.synced(CheckpointSync::Directory);
                        syncing = Some(through);
                        now + TICK_PERIOD_NS
                    }
                    Step::End => panic!("a live run stopped"),
                };
            }
            run.append(&mut state, second, second + offset);
            assert!(state.progress.age_ns(now) <= LIMIT_NS, "offset {offset}");
        }
        assert_eq!(state.progress.longest_ns, 31 * TICK_PERIOD_NS);
        assert_eq!(state.progress.durable, 150);
        assert_eq!(state.progress.directories, 5);
        assert!((5..=8).contains(&state.progress.files));
    }
}

#[test]
fn a_stalled_flush_reports_the_oldest_unconfirmed_append_and_all_its_successors() {
    // Goal: a blocked device cannot claim healthy recording after 60 seconds of backlog.
    // Method: take a batch without completing it. Rotate and pause while its sync is stuck.
    let mut run = Trial::new("blocked");
    let mut state = State::new(&run.appender).unwrap();
    let mut batch = Checkpoint::new(&run.appender).unwrap();
    run.append(&mut state, 0, 59);
    let step = state.next(30 * TICK_PERIOD_NS, &mut batch).unwrap();
    assert!(matches!(step, Step::Sync(1)));
    run.append(&mut state, 60, 119);

    state.sampled(LIMIT_NS + 1).unwrap();
    state.observe(&run.appender, &run.second.tick, Outcome::Paused);
    let result = state.finish_append(LIMIT_NS + 1);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(state.progress.sampled, 3);
    assert_eq!(state.progress.appended, 2);
    assert_eq!(state.progress.durable, 0);
    assert_eq!(state.progress.age_ns(LIMIT_NS + 1), LIMIT_NS + 1);
}

#[test]
fn a_failed_watchdog_clock_stops_recording() {
    // Fail the independent clock between ticks. Stop before a new write can block.
    let run = Trial::new("clock-failure");
    let shared = Mutex::new(State::new(&run.appender).unwrap());

    let failed = Err(io::Error::from(io::ErrorKind::InvalidData));
    let deadline = super::watchdog::check(&shared, failed);
    let append = shared.lock().unwrap().sampled(0);

    assert_eq!(deadline.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(append.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn a_pause_after_a_watchdog_timeout_keeps_the_longest_delay() {
    // Let the watchdog see a stalled append before a full disk turns it into a pause.
    let run = Trial::new("late-pause");
    let mut state = State::new(&run.appender).unwrap();
    state.sampled(0).unwrap();
    let shared = Mutex::new(state);

    let deadline = super::watchdog::check(&shared, Ok(61 * TICK_PERIOD_NS));
    let mut state = shared.lock().unwrap();
    let at_timeout = state.progress.longest_ns;
    state.observe(&run.appender, &run.second.tick, Outcome::Paused);
    let append = state.finish_append(62 * TICK_PERIOD_NS);

    assert_eq!(deadline.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(at_timeout, 61 * TICK_PERIOD_NS);
    assert_eq!(append.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(state.progress.longest_ns, 62 * TICK_PERIOD_NS);
    assert_eq!(state.progress.age_ns(63 * TICK_PERIOD_NS), 0);
}

#[test]
fn a_gap_after_a_stalled_first_append_keeps_the_missed_deadline() {
    // Detect a late append even if it returns before the watchdog runs. Fail the first
    // write after 61 awake seconds, leaving no file to confirm.
    let run = Trial::new("late-gap");
    let mut state = State::new(&run.appender).unwrap();
    let gap = Outcome::Gap {
        error: io::ErrorKind::Other,
        cleanup: None,
    };
    state.sampled(0).unwrap();

    state.observe(&run.appender, &run.second.tick, gap);
    let result = state.finish_append(61 * TICK_PERIOD_NS);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(state.progress.longest_ns, 61 * TICK_PERIOD_NS);
    assert_eq!(state.progress.age_ns(62 * TICK_PERIOD_NS), 0);
    assert_eq!(state.progress.appended, 0);
}

#[test]
fn an_append_during_a_sync_needs_its_own_confirmation() {
    // Goal: only observations already in the batch can count as durable. A weaker flush
    // keeps the unconfirmed sample and its age visible.
    // Method: rotate during a checkpoint, confirm only its input, then finish with plain sync.
    let mut run = Trial::new("concurrent");
    run.second.tick.tick = 8;
    let mut state = State::new(&run.appender).unwrap();
    let mut batch = Checkpoint::new(&run.appender).unwrap();
    run.append(&mut state, 0, 30);
    let step = state.next(30 * TICK_PERIOD_NS, &mut batch).unwrap();
    assert!(matches!(step, Step::Sync(1)));
    run.append(&mut state, 31, 61);

    state
        .confirmed(1, 32 * TICK_PERIOD_NS, Ok(Synced::Full))
        .unwrap();

    assert_eq!(state.progress.durable, 1);
    assert_eq!(state.progress.durable_tick, 9);
    assert_eq!(
        state.progress.age_ns(33 * TICK_PERIOD_NS),
        2 * TICK_PERIOD_NS
    );
    state.stopping = true;
    let mut last = Checkpoint::new(&run.appender).unwrap();
    let step = state.next(33 * TICK_PERIOD_NS, &mut last).unwrap();
    assert!(matches!(step, Step::Sync(2)));
    let result = state.confirmed(2, 34 * TICK_PERIOD_NS, Ok(Synced::Plain));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
    assert_eq!(state.progress.durable, 1);
    assert_eq!(state.progress.plain, 1);
    assert_eq!(state.progress.durable_tick, 9);
    assert_eq!(state.progress.oldest_ns, Some(31 * TICK_PERIOD_NS));
}

#[test]
fn a_plain_startup_sync_refuses_recording_before_the_first_sample() {
    // Goal: a later file flush cannot confirm an unconfirmed recording directory.
    // Method: start the checkpoint worker with a plain startup result.
    let run = Trial::new("plain-start");
    let timebase = super::Timebase::read().unwrap();

    let result = super::Checkpoints::start(&run.appender, timebase, Synced::Plain);

    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Unsupported));
}

#[test]
fn a_minute_asleep_does_not_age_an_unconfirmed_sample() {
    // Goal: only awake seconds count toward the loss allowance.
    // Method: suspend for 61 seconds between two observations taken one awake second apart.
    let mut run = Trial::new("suspend");
    let mut state = State::new(&run.appender).unwrap();
    run.append(&mut state, 1, 1);

    run.second.tick.tick += 61;
    run.append(&mut state, 2, 63);

    assert_eq!(run.second.tick.continuous_ns, 63 * TICK_PERIOD_NS);
    assert_eq!(
        state.progress.age_ns(run.second.tick.awake_ns),
        TICK_PERIOD_NS
    );
    assert_eq!(state.progress.appended, 2);
}

#[test]
fn a_batch_awaiting_confirmation_reports_its_completed_file_syncs() {
    // Count work even if shutdown stops waiting. Flush two parts and withhold confirmation.
    let mut run = Trial::new("awaiting-confirmation");
    let mut state = State::new(&run.appender).unwrap();
    let mut batch = Checkpoint::new(&run.appender).unwrap();
    run.append(&mut state, 0, 59);
    run.append(&mut state, 1, 60);
    let step = state.next(30 * TICK_PERIOD_NS, &mut batch).unwrap();
    assert!(matches!(step, Step::Sync(2)));

    let shared = Mutex::new(state);
    super::flush_batch(&shared, &mut batch).unwrap();

    let state = shared.lock().unwrap();
    assert_eq!(state.progress.files, 2);
    assert_eq!(state.progress.directories, 1);
    assert_eq!(state.progress.durable, 0);
}

#[test]
fn a_failed_directory_sync_charges_completed_files_and_confirms_nothing() {
    // Goal: a partial checkpoint exposes the actual backlog and what it already cost.
    // Method: take a two-part batch, complete both files and fail its directory.
    let mut run = Trial::new("directory");
    let mut state = State::new(&run.appender).unwrap();
    let mut batch = Checkpoint::new(&run.appender).unwrap();
    run.append(&mut state, 0, 59);
    run.append(&mut state, 1, 60);
    let step = state.next(30 * TICK_PERIOD_NS, &mut batch).unwrap();
    assert!(matches!(step, Step::Sync(2)));

    let failed = Err(io::Error::from(io::ErrorKind::StorageFull));
    state.progress.synced(CheckpointSync::File);
    state.progress.synced(CheckpointSync::File);
    let result = state.confirmed(2, 31 * TICK_PERIOD_NS, failed);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
    assert_eq!(state.progress.files, 2);
    assert_eq!(state.progress.directories, 0);
    assert_eq!(state.progress.durable, 0);
    assert_eq!(state.progress.oldest_ns, Some(0));
}

#[test]
fn a_late_confirmation_keeps_the_timeout_and_only_the_newer_backlog() {
    // Goal: a late full flush neither hides the missed deadline nor inflates the backlog.
    // Method: finish the first batch after 61 awake seconds, with a second batch waiting.
    let mut run = Trial::new("late");
    let mut state = State::new(&run.appender).unwrap();
    let mut batch = Checkpoint::new(&run.appender).unwrap();
    run.append(&mut state, 0, 0);
    let step = state.next(30 * TICK_PERIOD_NS, &mut batch).unwrap();
    assert!(matches!(step, Step::Sync(1)));
    run.append(&mut state, 31, 31);

    let result = state.confirmed(1, 61 * TICK_PERIOD_NS, Ok(Synced::Full));

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(state.progress.durable, 1);
    assert_eq!(state.progress.oldest_ns, Some(31 * TICK_PERIOD_NS));
    assert_eq!(state.progress.longest_ns, 61 * TICK_PERIOD_NS);
    assert_eq!(state.failed, Some(io::ErrorKind::TimedOut));
}

struct Trial {
    appender: Appender,
    second: Second,
    _recording: Recording,
}

impl Trial {
    fn new(name: &str) -> Self {
        let path = scratch::directory().join(format!("checkpoint-{name}"));
        let recording = Recording::open(&path).unwrap();
        let run = Run {
            identity: [1; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let mut facts = [0; FACTS_BYTES_MAX];
        let length = facts_encode(&Facts::default(), &mut facts).unwrap();
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: &facts[..length],
        };
        Self {
            appender: Appender::new(&recording, run, &start).unwrap(),
            second: Second::new(),
            _recording: recording,
        }
    }

    fn append(&mut self, state: &mut State, second: u64, wall_second: u64) {
        let tick = &mut self.second.tick;
        tick.tick += 1;
        tick.wall_ns = (1_796_119_200 + wall_second) * TICK_PERIOD_NS;
        tick.continuous_ns = tick.tick * TICK_PERIOD_NS;
        tick.awake_ns = second * TICK_PERIOD_NS;
        state.sampled(tick.awake_ns).unwrap();
        let outcome = self.appender.append(&self.second, |_| unreachable!());
        assert_eq!(outcome, Outcome::Written);
        state.observe(&self.appender, &self.second.tick, outcome);
        state.finish_append(self.second.tick.awake_ns).unwrap();
    }
}
