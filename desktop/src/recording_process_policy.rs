//! When the app starts the recording process, what it does as the process that serves the
//! recording comes and goes, and what it shows. Times are the moments since the app began
//! supervising, so a test steps them as it likes.
use std::time::Duration;

use collector::files::channel::{PAUSED, PROTOCOL, RECORDING, REFUSED, STARTING, STOPPED};

#[cfg(test)]
#[path = "recording_process_policy_tests.rs"]
mod tests;

/// The first wait before a process that exited is started again, doubled at each exit in a row.
const WAIT_FIRST: Duration = Duration::from_secs(1);
/// The longest wait. A run at least this long starts the waits again at the first, since a
/// process that recorded that long was not failing to start.
const WAIT_MAX: Duration = Duration::from_secs(300);
/// A run shorter than this is a quick exit, and three in a row stop the recording until the user
/// retries, since a process that crashes as it starts would crash at every start.
const QUICK_EXIT_LIMIT: Duration = Duration::from_secs(10);
const QUICK_EXITS_MAX: u32 = 3;
/// How long a started process may leave its channel unanswered before the window says so.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// The longest reason kept, so a process cannot grow the app's memory with one line.
const REASON_BYTES_MAX: usize = 512;
/// The reason a start that found another process serving the recording waits for, which the
/// app follows in its place once it answers.
const SERVED_ELSEWHERE: &str = "another recording process serves this recording";

const _: () = {
    assert!(WAIT_FIRST.as_secs() > 0);
    assert!(WAIT_FIRST.as_secs() < WAIT_MAX.as_secs());
    assert!(QUICK_EXIT_LIMIT.as_secs() < WAIT_MAX.as_secs());
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    None,
    /// Start the app's own process.
    Start,
    /// Ask the process that serves a refused start to start again.
    Retry,
    /// Let go of the process the app cannot follow, ending it where it is the app's own.
    End,
}

pub(super) struct Policy {
    state: State,
    /// The exits in a row of the app's own process, each within `QUICK_EXIT_LIMIT` of its start.
    quick_exits: u32,
    /// The wait before the start after the next exit.
    wait_next: Duration,
    /// Why the app cannot follow the process it follows, which stops the recording once the app
    /// has let it go.
    refused: Option<String>,
}

enum State {
    /// Nothing serves the recording, and the app's own process starts at `until`, where the last
    /// one ended for `reason`, or at once where none ran yet or the user retried.
    Waiting {
        until: Duration,
        reason: Option<String>,
    },
    /// The app's own process runs since `started`, and the app does not follow it: it has not
    /// served its channel yet, or its channel ended, after it served `said` as why it stops.
    Starting {
        started: Duration,
        said: Option<String>,
    },
    /// The app follows the process that serves the recording: its own, started at `ours`, or
    /// another's where `ours` is `None`.
    Following {
        ours: Option<Duration>,
        greeted: bool,
        served: Served,
    },
    /// No process of the app's runs until the user retries, because of `reason`.
    Stopped { reason: String },
}

/// What the followed process served last of its state.
enum Served {
    Nothing,
    Starting,
    Recording,
    Paused(String),
    Refused(String),
    /// Why it is about to exit.
    Stopped(String),
}

impl Served {
    fn stopped_reason(self) -> Option<String> {
        match self {
            Self::Stopped(reason) => Some(reason),
            Self::Nothing
            | Self::Starting
            | Self::Recording
            | Self::Paused(_)
            | Self::Refused(_) => None,
        }
    }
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
            refused: None,
        }
    }

    /// A recording stopped from the start because of `reason`, which the app cannot serve.
    pub fn stopped(reason: &str) -> Self {
        Self {
            state: State::Stopped {
                reason: reason_bounded(reason),
            },
            ..Self::new()
        }
    }

    /// Whether the app looks for a process to follow: not while it follows one, and not while
    /// the recording is stopped, until the user retries.
    pub fn connects(&self) -> bool {
        match &self.state {
            State::Waiting { .. } | State::Starting { .. } => true,
            State::Following { .. } | State::Stopped { .. } => false,
        }
    }

    /// What to do at `now`. The app starts its own process only where nothing serves the
    /// recording, which it learned by finding nothing to follow.
    pub fn step(&self, now: Duration) -> Action {
        match &self.state {
            State::Waiting { until, .. } if now >= *until => Action::Start,
            State::Waiting { .. }
            | State::Starting { .. }
            | State::Following { .. }
            | State::Stopped { .. } => Action::None,
        }
    }

    /// The app's own process started at `now`, as `step` asked.
    pub fn started(&mut self, now: Duration) {
        assert!(matches!(self.state, State::Waiting { .. }));
        self.state = State::Starting {
            started: now,
            said: None,
        };
    }

    /// The app connected at `now` to the process that serves the recording: its own where it
    /// runs one, another's otherwise.
    pub fn connected(&mut self, now: Duration) {
        let ours = match &self.state {
            State::Starting { started, .. } => Some(*started),
            State::Waiting { .. } | State::Stopped { .. } => None,
            State::Following { .. } => unreachable!("the app follows one process at once"),
        };
        assert!(ours.is_none_or(|started| started <= now));
        self.state = State::Following {
            ours,
            greeted: false,
            served: Served::Nothing,
        };
    }

    /// The followed process served `line`: first the protocol it speaks, then its state. A
    /// first line of another protocol asks the app to let the process go, and a later line of no
    /// known form changes nothing.
    pub fn served(&mut self, line: &str) -> Action {
        let State::Following {
            greeted, served, ..
        } = &mut self.state
        else {
            return Action::None;
        };
        if !*greeted {
            if line == PROTOCOL {
                *greeted = true;
                return Action::None;
            }
            self.refuse(&format!(
                "the recording process is of another build of Flightdeck: its first line was \
                 \"{line}\""
            ));
            return Action::End;
        }
        if line == STARTING {
            *served = Served::Starting;
        } else if line == RECORDING {
            *served = Served::Recording;
        } else if let Some(why) = line.strip_prefix(PAUSED) {
            *served = Served::Paused(reason_bounded(why));
        } else if let Some(why) = line.strip_prefix(REFUSED) {
            *served = Served::Refused(reason_bounded(why));
        } else if let Some(why) = line.strip_prefix(STOPPED) {
            *served = Served::Stopped(reason_bounded(why));
        }
        Action::None
    }

    /// The app cannot follow the process it follows, because of `reason`, so the recording stops
    /// once the app has let the process go, which it brings about.
    pub fn refuse(&mut self, reason: &str) {
        self.refused.get_or_insert_with(|| reason_bounded(reason));
    }

    /// The followed process's channel ended at `now`. The app's own process is left to exit,
    /// and another's leaves the recording to the app's own, started at once.
    pub fn disconnected(&mut self, now: Duration) {
        let State::Following { ours, served, .. } = self.state_take() else {
            unreachable!("only a followed process's channel ends");
        };
        let said = served.stopped_reason();
        self.state = match (ours, self.refused.take()) {
            (Some(started), refused) => {
                // The app's own process is refused at its exit, which the app brings about.
                self.refused = refused;
                State::Starting { started, said }
            }
            (None, Some(reason)) => State::Stopped { reason },
            (None, None) => State::Waiting {
                until: now,
                reason: said,
            },
        };
    }

    /// The app's own process exited at `now`, as `how` says, such as `exited with code 1`. The
    /// app has let go of its channel, so the process is followed no more.
    pub fn exited(&mut self, now: Duration, how: &str) {
        let (started, said) = match self.state_take() {
            State::Starting { started, said } => (started, said),
            State::Following {
                ours: Some(started),
                served,
                ..
            } => (started, served.stopped_reason()),
            State::Waiting { .. } | State::Following { ours: None, .. } | State::Stopped { .. } => {
                unreachable!("only the app's own running process exits")
            }
        };
        if let Some(reason) = self.refused.take() {
            self.state = State::Stopped { reason };
            return;
        }
        let ran = now.saturating_sub(started);
        let reason =
            said.unwrap_or_else(|| reason_bounded(&format!("the recording process {how}")));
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

    /// The app's own process exited at `now` because another process serves the recording,
    /// which the app follows once it answers. It is no crash, so it counts toward no stop, but
    /// the next start waits as after any exit, so a process that holds the channel and never
    /// answers does not make the app start one process after another.
    pub fn served_elsewhere(&mut self, now: Duration) {
        match &mut self.state {
            State::Starting { .. } => {
                self.state = State::Waiting {
                    until: now.saturating_add(self.wait_next),
                    reason: Some(SERVED_ELSEWHERE.to_owned()),
                };
                self.wait_next = self.wait_next.saturating_mul(2).min(WAIT_MAX);
            }
            // The app connected to the process that serves before its own found it serving.
            State::Following { ours, .. } => *ours = None,
            State::Waiting { .. } | State::Stopped { .. } => {
                unreachable!("only the app's own running process exits")
            }
        }
    }

    /// The user asked at `now` to start the recording again: a refused process is asked to
    /// start again, and a stopped recording starts at once with three tries again.
    pub fn retry(&mut self, now: Duration) -> Action {
        match &self.state {
            State::Following {
                served: Served::Refused(_),
                ..
            } => Action::Retry,
            State::Stopped { .. } => {
                self.quick_exits = 0;
                self.wait_next = WAIT_FIRST;
                self.state = State::Waiting {
                    until: now,
                    reason: None,
                };
                Action::None
            }
            State::Waiting { .. } | State::Starting { .. } | State::Following { .. } => {
                Action::None
            }
        }
    }

    /// Takes the state out to move its parts into the next, leaving one that holds nothing,
    /// which every caller replaces before it returns.
    fn state_take(&mut self) -> State {
        std::mem::replace(
            &mut self.state,
            State::Waiting {
                until: Duration::ZERO,
                reason: None,
            },
        )
    }

    /// The notice the window shows at `now`, and whether it offers a retry, or none while the
    /// recording is under way.
    pub fn status(&self, now: Duration) -> Option<(String, bool)> {
        match &self.state {
            State::Following { served, .. } => status_served(served),
            State::Starting { started, .. } => {
                Some((status_starting(now.saturating_sub(*started)), false))
            }
            State::Waiting { reason: None, .. } => {
                Some(("Starting the recording".to_owned(), false))
            }
            State::Waiting {
                until,
                reason: Some(reason),
            } => {
                let left = until.saturating_sub(now).as_millis().div_ceil(1_000);
                Some((format!("Recording restarts in {left} s: {reason}"), false))
            }
            State::Stopped { reason } => Some((format!("Recording stopped: {reason}"), true)),
        }
    }
}

/// The notice of a followed process that served `served`.
fn status_served(served: &Served) -> Option<(String, bool)> {
    match served {
        Served::Recording => None,
        Served::Nothing | Served::Starting => Some(("Starting the recording".to_owned(), false)),
        Served::Paused(reason) => Some((format!("Recording paused: {reason}"), false)),
        Served::Refused(reason) => Some((format!("Recording stopped: {reason}"), true)),
        Served::Stopped(reason) => Some((format!("Recording stopped: {reason}"), false)),
    }
}

/// The notice of the app's own process that has run for `ran` and not answered on its channel.
fn status_starting(ran: Duration) -> String {
    if ran < SILENCE_LIMIT {
        return "Starting the recording".to_owned();
    }
    format!(
        "Starting the recording: the recording process has not answered for {} s",
        ran.as_secs()
    )
}

/// `reason` cut to `REASON_BYTES_MAX` at a character's boundary.
fn reason_bounded(reason: &str) -> String {
    collector::text_cut(reason, REASON_BYTES_MAX).to_owned()
}
