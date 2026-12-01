//! The attempts of the Store's thread that its byte budget refused, each of which waits until as
//! many bytes as its refused charge asked for come free, so no refused attempt repeats a refusal
//! already known. The pages read one flag, up while any of them but a left-out minute is refused.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::ByteBudget;
use persistence::resources::Refusal;

#[cfg(test)]
#[path = "refusals_tests.rs"]
mod tests;

/// An attempt of the Store's thread the budget can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attempt {
    /// The admission of the ring's next tick.
    LiveAdmission,
    /// The take of the ring's next tick once admitted, which charges the sample of the second
    /// the live span lets go of.
    LiveTake,
    /// The catch-up's read of what the recording sealed since the newest second held.
    CatchUp,
    /// A step of the launch.
    Launch,
    /// The opening of the newest run's ring.
    Follow,
    /// The read of a minute a load left out for the budget, which costs only that minute's
    /// seconds.
    LeftOut,
}

const ATTEMPTS: usize = 6;

impl Attempt {
    const fn index(self) -> usize {
        match self {
            Self::LiveAdmission => 0,
            Self::LiveTake => 1,
            Self::CatchUp => 2,
            Self::Launch => 3,
            Self::Follow => 4,
            Self::LeftOut => 5,
        }
    }

    /// Whether the pages show this attempt refused.
    fn shown(self) -> bool {
        self != Self::LeftOut
    }
}

const ALL: [Attempt; ATTEMPTS] = [
    Attempt::LiveAdmission,
    Attempt::LiveTake,
    Attempt::CatchUp,
    Attempt::Launch,
    Attempt::Follow,
    Attempt::LeftOut,
];

const _: () = {
    let mut index = 0;
    while index < ATTEMPTS {
        assert!(ALL[index].index() == index);
        index += 1;
    }
};

/// A refused attempt, by the free bytes it needs to fit again: its refused charge, and what it
/// held as it was refused and let go of once it ended.
#[derive(Clone, Copy, Debug)]
struct Refused {
    need_bytes: usize,
}

impl Refused {
    /// The free bytes an attempt needs that the budget refused as `refusal`, once it ended with
    /// the budget holding `used_bytes`.
    fn of(refusal: Option<Refusal>, used_bytes: usize) -> Self {
        // A refusal this thread did not see, which no attempt's charge makes, waits for one byte.
        let Some(refusal) = refusal else {
            return Self { need_bytes: 1 };
        };

        let let_go_bytes = refusal.used_bytes.saturating_sub(used_bytes);
        Self {
            need_bytes: refusal.charge_bytes.saturating_add(let_go_bytes),
        }
    }

    fn waits(self, budget: &ByteBudget) -> bool {
        budget.maximum().saturating_sub(budget.used()) < self.need_bytes
    }
}

pub(super) struct Refusals {
    refused: [Option<Refused>; ATTEMPTS],
    /// Whether an attempt the pages show is refused, which the pages read through the Store's
    /// query handle.
    shown: Arc<AtomicBool>,
    /// How many times each attempt ran, which a test reads.
    attempts: [u64; ATTEMPTS],
}

impl Refusals {
    pub(super) fn new(shown: Arc<AtomicBool>) -> Self {
        shown.store(false, Ordering::Release);

        Self {
            refused: [None; ATTEMPTS],
            shown,
            attempts: [0; ATTEMPTS],
        }
    }

    /// The flag the pages read.
    pub(super) fn shown(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shown)
    }

    /// Whether `attempt` was refused and the bytes its refusal asked for have not come free.
    pub(super) fn waits(&self, attempt: Attempt, budget: &ByteBudget) -> bool {
        self.refused[attempt.index()].is_some_and(|refused| refused.waits(budget))
    }

    /// Whether `attempt` was refused, freed or not.
    pub(super) fn refused(&self, attempt: Attempt) -> bool {
        self.refused[attempt.index()].is_some()
    }

    /// Counts an attempt of `attempt` that is about to run, and forgets the charges refused before
    /// it, so a refusal of the attempt reads its own. The caller decides with `waits` whether it
    /// runs, since other threads charge the budget and a second look may answer otherwise.
    pub(super) fn attempt_now(&mut self, attempt: Attempt, budget: &ByteBudget) {
        budget.refusal_forget_here();
        let attempts = &mut self.attempts[attempt.index()];
        *attempts = attempts.saturating_add(1);
    }

    /// Records that the budget refused `attempt`, which has ended, by the refusal this thread met.
    pub(super) fn refuse(&mut self, attempt: Attempt, budget: &ByteBudget) {
        self.refused[attempt.index()] = Some(Refused::of(budget.refusal_here(), budget.used()));
        self.show();
    }

    /// Records that `attempt` went through, or that what it was an attempt at is gone.
    pub(super) fn clear(&mut self, attempt: Attempt) {
        if self.refused[attempt.index()].take().is_some() {
            self.show();
        }
    }

    /// Asserts that the pages' flag says what the record holds.
    pub(super) fn assert_shown(&self) {
        assert_eq!(self.shown.load(Ordering::Acquire), self.any_shown());
    }

    /// The free bytes `attempt` needs to fit again, where the budget refused it.
    #[cfg(test)]
    pub(super) fn need_bytes(&self, attempt: Attempt) -> Option<usize> {
        self.refused[attempt.index()].map(|refused| refused.need_bytes)
    }

    #[cfg(test)]
    pub(super) fn attempts(&self, attempt: Attempt) -> u64 {
        self.attempts[attempt.index()]
    }

    fn any_shown(&self) -> bool {
        ALL.iter()
            .any(|attempt| attempt.shown() && self.refused(*attempt))
    }

    fn show(&self) {
        self.shown.store(self.any_shown(), Ordering::Release);
    }
}
