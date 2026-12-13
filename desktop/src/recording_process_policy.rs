//! When the app starts the recording process, and what it shows of it. Times are the moments
//! since the app began supervising, so a test steps them as it likes.
use std::time::Duration;

use collector::files::told;

#[cfg(test)]
#[path = "recording_process_policy_tests.rs"]
mod tests;

/// The first wait before a process that exited is started again, doubled at each exit in a row.
const WAIT_FIRST: Duration = Duration::from_secs(1);
/// The longest wait. A run at least this long starts the waits again at the first, since a
/// process that recorded that long was not failing to start.
const WAIT_MAX: Duration = Duration::from_secs(300);
/// A run shorter than this is a quick exit, and three in a row stop the recording until the user
/// retries, since a process that cannot start would fail every start.
const QUICK_EXIT_LIMIT: Duration = Duration::from_secs(10);
const QUICK_EXITS_MAX: u32 = 3;
/// How long a started process may say nothing past its protocol before the window says so.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// The longest reason kept, so a process cannot grow the app's memory with one line.
const REASON_BYTES_MAX: usize = 512;

const _: () = {
    assert!(WAIT_FIRST.as_secs() > 0);
    assert!(WAIT_FIRST.as_secs() < WAIT_MAX.as_secs());
    assert!(QUICK_EXIT_LIMIT.as_secs() < WAIT_MAX.as_secs());
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    None,
    Start,
    /// End the running process, which the app cannot follow.
    End,
}

pub(super) struct Policy {
    state: State,
    /// The exits in a row, each within `QUICK_EXIT_LIMIT` of its start.
    quick_exits: u32,
    /// The wait before the start after the next exit.
    wait_next: Duration,
}

enum State {
    /// No process runs, and one starts at `until`, where the last one ended for `reason`, or at
    /// once where none ran yet or the user retried.
    Waiting {
        until: Duration,
        reason: Option<String>,
    },
    /// A process runs since `started`.
    Running {
        started: Duration,
        /// Whether its first line named the protocol of this build.
        greeted: bool,
        /// What it wrote last of its state.
        told: Told,
        /// Whether a minute still awaits a retry, independent of any pause.
        unsaved: bool,
        /// The reason it gave for the exit to come, where it wrote one.
        stopping: Option<String>,
        /// Why the app cannot follow it, where it cannot, which stops the recording at its exit.
        refused: Option<String>,
    },
    /// No process runs until the user retries, because of `reason`.
    Stopped { reason: String },
}

enum Told {
    Nothing,
    Recording,
    /// Paused, for the reason the process gave.
    Paused(String),
}

impl Policy {
    pub fn new() -> Self {
        Self {
            state: State::Waiting {
                until: Duration::ZERO,
                reason: None,
            },
            quick_exits: 0,
            wait_next: WAIT_FIRST,
        }
    }

    /// What to do at `now`.
    pub fn step(&self, now: Duration) -> Action {
        match &self.state {
            State::Waiting { until, .. } if now >= *until => Action::Start,
            State::Waiting { .. } | State::Running { .. } | State::Stopped { .. } => Action::None,
        }
    }

    /// A process started at `now`, as `step` asked.
    pub fn started(&mut self, now: Duration) {
        assert!(matches!(self.state, State::Waiting { .. }));
        self.state = State::Running {
            started: now,
            greeted: false,
            told: Told::Nothing,
            unsaved: false,
            stopping: None,
            refused: None,
        };
    }

    /// The running process wrote `line`: first the protocol it speaks, then that it records,
    /// that it paused and why, whether a minute is unsaved, or why it is about to stop.
    /// A first line of another protocol asks for the process to end, and a later line of
    /// no known form changes nothing.
    pub fn told(&mut self, line: &str) -> Action {
        let State::Running {
            greeted,
            told,
            unsaved,
            stopping,
            ..
        } = &mut self.state
        else {
            return Action::None;
        };
        if !*greeted {
            if line == told::PROTOCOL {
                *greeted = true;
                return Action::None;
            }
            self.refuse(&format!(
                "the recording process is of another build of Flightdeck: its first line was \
                 \"{line}\""
            ));
            return Action::End;
        }
        if line == told::RECORDING {
            *told = Told::Recording;
        } else if let Some(why) = line.strip_prefix(told::PAUSED) {
            *told = Told::Paused(reason_bounded(why));
        } else if line == told::UNSAVED {
            *unsaved = true;
        } else if line == told::SAVED {
            *unsaved = false;
        } else if let Some(why) = line.strip_prefix(told::STOPPED) {
            *stopping = Some(reason_bounded(why));
        }
        Action::None
    }

    /// The app cannot follow the running process, because of `reason`, so the recording stops
    /// at its exit, which the app brings about.
    pub fn refuse(&mut self, reason: &str) {
        let State::Running { refused, .. } = &mut self.state else {
            unreachable!("only a running process is refused");
        };
        refused.get_or_insert_with(|| reason_bounded(reason));
    }

    /// The running process exited at `now`, as `how` says, such as `exited with code 1`.
    pub fn exited(&mut self, now: Duration, how: &str) {
        let State::Running {
            started,
            stopping,
            refused,
            ..
        } = &mut self.state
        else {
            unreachable!("only a running process exits");
        };
        if let Some(reason) = refused.take() {
            self.state = State::Stopped { reason };
            return;
        }
        let ran = now.saturating_sub(*started);
        let reason = match stopping.take() {
            Some(reason) => reason,
            None => reason_bounded(&format!("the recording process {how}")),
        };
        if ran < QUICK_EXIT_LIMIT {
            self.quick_exits = self.quick_exits.strict_add(1);
        } else {
            self.quick_exits = 0;
        }
        if ran >= WAIT_MAX {
            self.wait_next = WAIT_FIRST;
        }
        if self.quick_exits >= QUICK_EXITS_MAX {
            self.state = State::Stopped { reason };
            return;
        }
        self.state = State::Waiting {
            until: now.saturating_add(self.wait_next),
            reason: Some(reason),
        };
        self.wait_next = self.wait_next.saturating_mul(2).min(WAIT_MAX);
    }

    /// The user asked at `now` to start a stopped recording again, with three tries again.
    pub fn retry(&mut self, now: Duration) {
        if !matches!(self.state, State::Stopped { .. }) {
            return;
        }
        self.quick_exits = 0;
        self.wait_next = WAIT_FIRST;
        self.state = State::Waiting {
            until: now,
            reason: None,
        };
    }

    /// The notice the window shows at `now`, and whether it offers a retry, or none while the
    /// recording is under way.
    pub fn status(&self, now: Duration) -> Option<(String, bool)> {
        match &self.state {
            State::Running {
                told: Told::Recording,
                unsaved: false,
                ..
            } => None,
            State::Running {
                told: Told::Recording,
                unsaved: true,
                ..
            } => Some((
                "Recording, but a minute could not be saved. Flightdeck will try again.".to_owned(),
                false,
            )),
            State::Running {
                told: Told::Paused(reason),
                ..
            } => Some((format!("Recording paused: {reason}"), false)),
            State::Running {
                told: Told::Nothing,
                started,
                ..
            } => Some((status_starting(now.saturating_sub(*started)), false)),
            State::Waiting { reason: None, .. } => {
                Some(("Starting the recording".to_owned(), false))
            }
            State::Waiting {
                until,
                reason: Some(reason),
            } => Some((status_restart(until.saturating_sub(now), reason), false)),
            State::Stopped { reason } => Some((format!("Recording stopped: {reason}"), true)),
        }
    }
}

/// The notice of a restart, for `reason`, with `left` of its wait to go. The whole seconds left
/// round up, so the count reaches 1 s and never 0 s. Once the wait is over the restart is due,
/// and the window, which reads this between the app's ticks, says it is under way until the
/// next tick starts the process.
fn status_restart(left: Duration, reason: &str) -> String {
    if left.is_zero() {
        return format!("Restarting the recording: {reason}");
    }
    let left_seconds = left.as_millis().div_ceil(1_000);
    format!("Recording restarts in {left_seconds} s: {reason}")
}

/// The notice of a process that has run for `ran` and not yet said it records.
fn status_starting(ran: Duration) -> String {
    if ran < SILENCE_LIMIT {
        return "Starting the recording".to_owned();
    }
    format!(
        "Starting the recording: the recording process has said nothing for {} s",
        ran.as_secs()
    )
}

/// `reason` cut to `REASON_BYTES_MAX` at a character's boundary.
fn reason_bounded(reason: &str) -> String {
    collector::text_cut(reason, REASON_BYTES_MAX).to_owned()
}
