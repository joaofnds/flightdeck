//! The memory the threads of one read decode their minutes in, together.
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// Bytes that a read's threads take from one bound together, as of a `SharedBudget`, though a
/// thread that finds too few left waits for the others to give theirs back.
pub(super) struct DecodeBudget {
    bytes: usize,
    left: Mutex<usize>,
    given_back: Condvar,
}

impl DecodeBudget {
    pub(super) fn new(bytes: usize) -> Self {
        Self {
            bytes,
            left: Mutex::new(bytes),
            given_back: Condvar::new(),
        }
    }

    /// Takes `bytes`, or the whole budget where it is smaller, so that a minute larger than all of
    /// it is decoded alone. Runs `before_wait` first where the others left too few. A thread that
    /// holds some of the budget takes no more, so the others always end and give back what this
    /// waits for.
    pub(super) fn take(&self, bytes: usize, before_wait: impl FnOnce()) -> DecodeBytes<'_> {
        let bytes = bytes.min(self.bytes);
        let mut left = self.left();
        if *left < bytes {
            drop(left);
            before_wait();
            left = (self.given_back)
                .wait_while(self.left(), |left| *left < bytes)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *left = left.strict_sub(bytes);
        DecodeBytes {
            budget: self,
            bytes,
        }
    }

    /// The bytes left. A thread that panics ends the read, and it changes them in one step, so
    /// they are right even then.
    fn left(&self) -> MutexGuard<'_, usize> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Bytes taken from a budget, which go back to it when this drops.
pub(super) struct DecodeBytes<'a> {
    budget: &'a DecodeBudget,
    bytes: usize,
}

impl Drop for DecodeBytes<'_> {
    fn drop(&mut self) {
        let mut left = self.budget.left();
        *left = left.strict_add(self.bytes);
        assert!(*left <= self.budget.bytes);
        self.budget.given_back.notify_all();
    }
}

#[cfg(test)]
#[path = "decode_budget_tests.rs"]
mod tests;
