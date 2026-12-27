//! When the app starts the recording process, and what it shows of it. Times are the moments
//! since the app began supervising, so a test steps them as it likes.
use std::rc::Rc;
use std::time::Duration;

use collector::files::told::{self, Apps, Cores, Progress, Readings, Reason};
use recording_files::lifecycle::Cleanup;

use crate::menu_bar_recent::Recent;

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
/// How long to wait for the first progress report before warning the user.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// How long the recorder may fall silent before the window says so. The bar already says that it
/// waits once a second is late, and a busy Mac holds a recorder up for a few seconds now and then.
const STALL_LIMIT: Duration = Duration::from_secs(6);
const DEFERRED: &str = "Recording, but a minute could not be saved. Flightdeck will try again.";
/// The longest reason kept, so a process cannot grow the app's memory with one line.
const REASON_BYTES_MAX: usize = 512;

const _: () = {
    assert!(WAIT_FIRST.as_secs() > 0);
    assert!(WAIT_FIRST.as_secs() < WAIT_MAX.as_secs());
    assert!(QUICK_EXIT_LIMIT.as_secs() < WAIT_MAX.as_secs());
    assert!(STALL_LIMIT.as_secs() > crate::live_dashboard::LATE_SECONDS_MAX);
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
        /// A pass may finish before the first sample.
        cleanup: Option<Cleanup>,
        /// What the last seconds it wrote read.
        recent: Rc<Recent>,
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
    /// It has given no reading yet, and starts again where the last one ended for the reason held.
    Starting(Option<String>),
    /// Paused, for the reason the process gave.
    Paused(String),
    Watching(Watch),
}

/// Progress reports carry the tick positions used to detect stalls.
struct Watch {
    latest: Progress,
    received: Duration,
    /// A write in flight has no result yet. Keep the last warning until it does.
    warning: Option<Warning>,
    /// A pause can arrive even if the corresponding report cannot fit in the pipe.
    pause: Option<String>,
}

/// What a report of progress says is wrong.
#[derive(Clone, Copy)]
struct Warning {
    message: &'static str,
    /// Whether readings are lost or may be, rather than one kind of them alone.
    losing: bool,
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
        let State::Waiting { reason, .. } = &mut self.state else {
            unreachable!("only a recording that waits starts");
        };
        self.state = State::Running {
            started: now,
            greeted: false,
            told: Told::Starting(reason.take()),
            cleanup: None,
            recent: Rc::default(),
            unsaved: false,
            stopping: None,
            refused: None,
        };
    }

    /// The running process wrote `line`: first the protocol it speaks, then that it records,
    /// that it paused and why, whether a minute is unsaved, cleanup results, what a second read, or
    /// why it will stop. A first line of another protocol asks for the process to end, and a
    /// later line of no known form changes nothing.
    pub fn told(&mut self, now: Duration, line: &str) -> Action {
        let State::Running {
            greeted,
            told,
            cleanup,
            recent,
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
        if let Some(why) = line.strip_prefix(told::STOPPED) {
            *stopping = Some(reason_bounded(why));
        } else if let Some(latest) = Progress::parse(line) {
            told.report(now, latest, unsaved);
        } else if let Some(readings) = Readings::parse(line) {
            Rc::make_mut(recent).take(now, &readings);
        } else if let Some(cores) = Cores::parse(line) {
            Rc::make_mut(recent).take_cores(&cores);
        } else if let Some(apps) = Apps::parse(line) {
            Rc::make_mut(recent).take_apps(&apps);
        } else if let Some(pass) = told::cleanup_parse(line) {
            *cleanup = Some(pass);
        } else if line == told::UNSAVED {
            *unsaved = true;
        } else if line == told::SAVED {
            *unsaved = false;
        } else if let Told::Watching(watch) = told {
            if let Some(why) = line.strip_prefix(told::PAUSED) {
                watch.pause = Some(reason_bounded(why));
            } else if line == told::RECORDING
                && watch
                    .pause
                    .as_ref()
                    .is_some_and(|why| !why.starts_with("recording checkpoint "))
            {
                watch.pause = None;
            }
        } else if line == told::RECORDING {
            if matches!(told, Told::Paused(_)) {
                *told = Told::Starting(None);
            }
        } else if let Some(why) = line.strip_prefix(told::PAUSED) {
            *told = Told::Paused(reason_bounded(why));
        }
        Action::None
    }

    pub fn progress(&self) -> Option<&Progress> {
        match &self.state {
            State::Running {
                told: Told::Watching(watch),
                ..
            } => Some(&watch.latest),
            _ => None,
        }
    }

    pub fn cleanup(&self) -> Option<&Cleanup> {
        match &self.state {
            State::Running { cleanup, .. } => cleanup.as_ref(),
            _ => None,
        }
    }

    /// What the last seconds read, none where they lie too long before `now` to stand for it.
    pub fn recent(&self, now: Duration) -> Option<&Rc<Recent>> {
        match &self.state {
            State::Running { recent, .. } => Some(recent).filter(|recent| recent.stands(now)),
            _ => None,
        }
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

    /// The notice the window shows at `now`, and whether it offers a retry.
    pub fn status(&self, now: Duration) -> Option<(String, bool)> {
        match &self.state {
            State::Running {
                told,
                unsaved,
                started,
                cleanup,
                ..
            } => {
                let recording = match told {
                    Told::Watching(watch) => watch.status(now, *unsaved),
                    Told::Paused(reason) => Some(format!("Recording paused: {reason}")),
                    Told::Starting(again) => {
                        let ran = now.saturating_sub(*started);
                        Some(status_starting(ran, again.as_deref()))
                    }
                };
                let warning = cleanup.as_ref().and_then(status_cleanup);
                let notice = match (recording, warning) {
                    (Some(message), Some(warning)) => format!("{message}\n{warning}"),
                    (Some(message), None) => message,
                    (None, Some(warning)) => warning.to_owned(),
                    (None, None) => return None,
                };
                Some((notice, false))
            }
            State::Waiting { reason: None, .. } => Some((STARTING.to_owned(), false)),
            State::Waiting {
                until,
                reason: Some(reason),
            } => Some((status_restart(until.saturating_sub(now), reason), false)),
            State::Stopped { reason } => Some((format!("Recording stopped: {reason}"), true)),
        }
    }

    /// Whether the recording lacks the readings of `now`, or cannot save what it read, for which
    /// `status` then has the words. One that has just started fails only once it takes long.
    pub fn failing(&self, now: Duration) -> bool {
        match &self.state {
            State::Running {
                told: Told::Watching(watch),
                unsaved,
                ..
            } => *unsaved || watch.failing(now),
            State::Running {
                told: Told::Starting(None),
                started,
                ..
            } => now.saturating_sub(*started) >= SILENCE_LIMIT,
            State::Waiting { reason, .. } => reason.is_some(),
            State::Running { .. } | State::Stopped { .. } => true,
        }
    }
}

/// What the window says of a cleanup that failed. One with files still to delete goes on by itself,
/// and Settings says how many are left.
fn status_cleanup(pass: &Cleanup) -> Option<&'static str> {
    if pass.failed {
        Some("Old readings could not be deleted. Flightdeck will try again.")
    } else {
        None
    }
}

impl Told {
    fn report(&mut self, now: Duration, latest: Progress, unsaved: &mut bool) {
        let received = if let Self::Watching(watch) = self {
            let Some(received) = watch.received_at(&latest, now) else {
                return;
            };
            if latest.reason == Reason::Writing {
                watch.latest = latest;
                watch.received = received;
                *unsaved |= latest.deferred;
                return;
            }
            received
        } else {
            now
        };
        let mut pause = None;
        let warning = if latest.reason == Reason::Writing {
            *unsaved |= latest.deferred;
            match self {
                Self::Paused(reason) => {
                    pause = Some(std::mem::take(reason));
                    None
                }
                Self::Starting(_) if latest.appended == 0 => Some(Warning {
                    message: STARTING,
                    losing: false,
                }),
                _ => None,
            }
        } else {
            *unsaved = latest.deferred;
            report_warning(&latest)
        };
        *self = Self::Watching(Watch {
            latest,
            received,
            warning,
            pause,
        });
    }
}

impl Watch {
    /// A final seal or a failed checkpoint can change the last tick without a new sample.
    /// Neither restarts the silence timer. A replay or a counter going back changes nothing.
    fn received_at(&self, next: &Progress, now: Duration) -> Option<Duration> {
        let last = &self.latest;
        if next.sampled < last.sampled
            || next.appended < last.appended
            || next.durable < last.durable
            || next.sealed < last.sealed
            || next.lost_ticks < last.lost_ticks
            || next.lost_values < last.lost_values
            || next == last
        {
            return None;
        }
        if last.reason == Reason::Writing
            && next.reason == Reason::Writing
            && next.appended == last.appended
        {
            return Some(self.received);
        }
        if next.sampled > last.sampled
            || (last.reason == Reason::Writing && next.reason != Reason::Writing)
        {
            return Some(now);
        }
        (next.reason == last.reason || next.reason == Reason::Checkpoint).then_some(self.received)
    }

    fn failing(&self, now: Duration) -> bool {
        self.pause.is_some()
            || self.warning.is_some_and(|warning| warning.losing)
            || now.saturating_sub(self.received) >= STALL_LIMIT
    }

    fn status(&self, now: Duration, unsaved: bool) -> Option<String> {
        if let Some(reason) = &self.pause {
            return Some(format!("Recording paused: {reason}"));
        }
        let mut message = self.warning.map(|warning| warning.message.to_owned());
        if unsaved {
            match &mut message {
                None => message = Some(DEFERRED.to_owned()),
                Some(warning) => {
                    warning.push_str(" A minute is unsaved. Flightdeck will try again.");
                }
            }
        }
        let elapsed = now.saturating_sub(self.received);
        if elapsed < STALL_LIMIT {
            return message;
        }
        let seconds = elapsed.as_secs();
        let stall = if self.latest.reason == Reason::Writing {
            format!("The disk has kept a reading waiting for {seconds} s")
        } else {
            format!("No new readings for {seconds} s")
        };
        Some(match message {
            Some(warning) => format!("{stall}. {warning}"),
            None => stall,
        })
    }
}

fn report_warning(report: &Progress) -> Option<Warning> {
    let message = match report.reason {
        Reason::Writing => unreachable!("a write in flight keeps the previous warning"),
        Reason::Recording if report.interfaces_failed => {
            return Some(Warning {
                message: "Network traffic could not be read. Everything else is still recorded.",
                losing: false,
            });
        }
        Reason::Recording => return None,
        Reason::Gap => "The newest reading could not be saved.",
        Reason::DiskFull => "Recording paused: the disk is full",
        Reason::Reserve => "Recording paused: the disk has too little room",
        Reason::Backlog => "Recording paused: too many readings wait to be saved",
        Reason::Checkpoint => "The newest readings may not be saved yet.",
    };
    Some(Warning {
        message,
        losing: true,
    })
}

/// The notice of a restart, for `reason`, with `left` of its wait to go. The whole seconds left
/// round up, so the count reaches 1 s and never 0 s. Once the wait is over the restart is due,
/// and the window, which reads this between the app's ticks, says it is under way until the
/// next tick starts the process.
fn status_restart(left: Duration, reason: &str) -> String {
    if left.is_zero() {
        return status_restarting(reason);
    }
    let left_seconds = left.as_millis().div_ceil(1_000);
    format!("Recording restarts in {left_seconds} s: {reason}")
}

fn status_restarting(reason: &str) -> String {
    format!("Restarting the recording: {reason}")
}

/// The notice of a process that has just started, which the first progress report ends.
pub const STARTING: &str = "Starting the recording";

/// The notice of a process that has run for `ran` without a progress report, `again` where one
/// before it ended, for that reason.
fn status_starting(ran: Duration, again: Option<&str>) -> String {
    if ran >= SILENCE_LIMIT {
        return format!("{STARTING}: no readings for {} s", ran.as_secs());
    }
    again.map_or_else(|| STARTING.to_owned(), status_restarting)
}

/// `reason` cut to `REASON_BYTES_MAX` at a character's boundary.
fn reason_bounded(reason: &str) -> String {
    collector::text_cut(reason, REASON_BYTES_MAX).to_owned()
}
