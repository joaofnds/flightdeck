//! When the app starts the recording process, and what it shows of it. Times are the moments
//! since the app began supervising, so a test steps them as it likes.
use std::time::Duration;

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
}

pub(super) struct Policy {
    state: State,
    /// The exits in a row, each within `QUICK_EXIT_LIMIT` of its start.
    quick_exits: u32,
    /// The wait before the next start after an exit.
    wait: Duration,
}

enum State {
    /// No process runs, and one starts at `until`, `wait` after the last one ended, which
    /// `reason` says why, where one did.
    Waiting {
        until: Duration,
        wait: Duration,
        reason: Option<String>,
    },
    /// A process runs since `started`, and wrote `told` last, with the reason it gave last where
    /// it wrote one.
    Running {
        started: Duration,
        told: Told,
        reason: Option<String>,
    },
    /// No process runs until the user retries, because of `reason`.
    Stopped { reason: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    Nothing,
    Recording,
    Paused,
}

impl Policy {
    pub fn new() -> Self {
        Self {
            state: State::Waiting {
                until: Duration::ZERO,
                wait: Duration::ZERO,
                reason: None,
            },
            quick_exits: 0,
            wait: WAIT_FIRST,
        }
    }

    /// What to do at `now`.
    pub fn step(&mut self, now: Duration) -> Action {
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
            told: Told::Nothing,
            reason: None,
        };
    }

    /// The running process wrote `line`: that it records, that it paused and why, or why it is
    /// about to stop. A line of no known form changes nothing.
    pub fn told(&mut self, line: &str) {
        let State::Running { told, reason, .. } = &mut self.state else {
            return;
        };
        if line == "recording" {
            *told = Told::Recording;
        } else if let Some(why) = line.strip_prefix("paused: ") {
            *told = Told::Paused;
            *reason = Some(reason_bounded(why));
        } else if let Some(why) = line.strip_prefix("stopped: ") {
            *reason = Some(reason_bounded(why));
        }
    }

    /// The running process exited at `now`, as `how` says, such as `exit status: 1`.
    pub fn exited(&mut self, now: Duration, how: &str) {
        let State::Running {
            started,
            told,
            reason,
        } = &self.state
        else {
            unreachable!("only a running process exits");
        };
        let ran = now.saturating_sub(*started);
        // A pause's reason says why the process stopped appending, not why it exited.
        let reason = match (told, reason) {
            (Told::Nothing | Told::Recording, Some(reason)) => reason.clone(),
            (Told::Paused, _) | (_, None) => {
                reason_bounded(&format!("the recording process exited with {how}"))
            }
        };
        if ran < QUICK_EXIT_LIMIT {
            self.quick_exits = self.quick_exits.strict_add(1);
        } else {
            self.quick_exits = 0;
        }
        if ran >= WAIT_MAX {
            self.wait = WAIT_FIRST;
        }
        if self.quick_exits >= QUICK_EXITS_MAX {
            self.state = State::Stopped { reason };
            return;
        }
        let wait = self.wait;
        self.state = State::Waiting {
            until: now.saturating_add(wait),
            wait,
            reason: Some(reason),
        };
        self.wait = wait.saturating_mul(2).min(WAIT_MAX);
    }

    /// The user asked at `now` to start a stopped recording again, with three tries again.
    pub fn retry(&mut self, now: Duration) {
        if !matches!(self.state, State::Stopped { .. }) {
            return;
        }
        self.quick_exits = 0;
        self.wait = WAIT_FIRST;
        self.state = State::Waiting {
            until: now,
            wait: Duration::ZERO,
            reason: None,
        };
    }

    /// The notice the window shows, and whether it offers a retry, or none while the recording
    /// is under way.
    pub fn status(&self) -> Option<(String, bool)> {
        match &self.state {
            State::Running {
                told: Told::Recording,
                ..
            } => None,
            State::Running {
                told: Told::Paused,
                reason,
                ..
            } => {
                let reason = reason.as_deref().unwrap_or("the process gave no reason");
                Some((format!("Recording paused: {reason}"), false))
            }
            State::Running {
                told: Told::Nothing,
                ..
            }
            | State::Waiting { reason: None, .. } => {
                Some(("Starting the recording".to_owned(), false))
            }
            State::Waiting {
                wait,
                reason: Some(reason),
                ..
            } => Some((
                format!("Recording restarts in {} s: {reason}", wait.as_secs()),
                false,
            )),
            State::Stopped { reason } => Some((format!("Recording stopped: {reason}"), true)),
        }
    }
}

/// `reason` cut to `REASON_BYTES_MAX` at a character's boundary.
fn reason_bounded(reason: &str) -> String {
    let mut end = reason.len().min(REASON_BYTES_MAX);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason[..end].to_owned()
}
