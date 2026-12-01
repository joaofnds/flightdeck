//! One replaceable request and one replaceable answer, separate from the UI View mailbox.
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::Thread;
use std::time::{Duration, Instant};

use collector::ring::RingWaker;

use super::{
    ByteBudget, CheckedCoverage, Held, QueryKey, QueryOutcome, QueryUnavailable, SourceGeneration,
};
use crate::live_app_response::Observation;

/// What a serve does with a question whose second the launch has not read the processes of.
#[derive(Clone, Copy)]
enum Awaiting {
    /// The question waits for a later serve, as it does where the launch reads on.
    InPlace,
    /// The asker hears that the launch has not read them, as it does where the launch reads
    /// none until the window shows again.
    NotYet,
}

#[derive(Clone)]
pub struct QueryHandle {
    shared: Arc<Shared>,
    thread: Thread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryRequest {
    pub epoch: u64,
    pub source: Option<SourceGeneration>,
    pub selection: QuerySelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuerySelection {
    FollowLatest,
    /// Follows the newest second as `FollowLatest` does, once the Store holds other than what
    /// the key names, the key of the answer the asker took last.
    FollowLatestAfter(QueryKey),
    Second {
        second: u64,
        alternative: u32,
    },
    Exact {
        observation: Observation,
        context_last_second: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryToken {
    pub epoch: u64,
    pub sequence: u64,
}

#[derive(Debug)]
pub struct QueryReply {
    pub token: QueryToken,
    pub outcome: QueryOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuerySubmitError {
    SequenceExhausted,
    Closed,
}

pub(crate) struct Queries {
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    sequence: AtomicU64,
    closed: AtomicBool,
    contexts: Arc<AtomicUsize>,
    /// Whether the Store's byte budget refused what it must read next, which its record of
    /// refused attempts writes.
    budget_refused: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    request: Option<(QueryToken, QueryRequest)>,
    in_flight: Option<QueryToken>,
    reply: Option<QueryReply>,
    replied: Option<Arc<dyn Fn() + Send + Sync>>,
    ring_waker: Option<Arc<RingWaker>>,
    /// When the last request came, or none before the first.
    requested_at: Option<Instant>,
    /// Whether the Store is in its steady wait, which a submit ends through the ring.
    steady_waiting: bool,
}

impl Shared {
    /// Ends the Store's wait on its ring where it waits on one, waking every reader of the ring.
    fn wake_ring(&self) {
        let ring_waker = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ring_waker
            .clone();
        wake(ring_waker);
    }

    /// Ends the Store's steady wait through its ring where the Store is in one, so a Store that
    /// is not wakes no other reader of the ring.
    fn wake_steady_ring(&self) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.steady_waiting {
            return;
        }
        let ring_waker = state.ring_waker.clone();
        drop(state);
        wake(ring_waker);
    }
}

/// Wakes every reader of the ring `ring_waker` wakes, where there is one.
fn wake(ring_waker: Option<Arc<RingWaker>>) {
    if let Some(ring_waker) = ring_waker {
        if let Err(errno) = ring_waker.wake() {
            eprintln!("flightdeck Store wake: errno {errno}");
        }
    }
}

impl Queries {
    /// Whether the Store's byte budget refused what it must read next.
    pub(crate) fn budget_refused(&self) -> bool {
        self.shared.budget_refused.load(Ordering::Acquire)
    }

    /// Ends the Store's steady wait where it is in one, for a stop or a show, which the Store's
    /// thread hears by an unpark that does not end that wait.
    pub(crate) fn wake_steady_store(&self) {
        self.shared.wake_steady_ring();
    }

    /// Begins the Store's steady wait on the ring `ring_waker` wakes, answering whether it began:
    /// only where no request waits and none came within `quiet` before `now`. Under the lock a
    /// submit takes, with the waker in place before the wait begins, so a request either waits
    /// here or finds the wait begun and ends it on the ring the Store waits on.
    pub(crate) fn steady_wait_begins(
        &self,
        now: Instant,
        quiet: Duration,
        ring_waker: Option<Arc<RingWaker>>,
    ) -> bool {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!state.steady_waiting);
        state.ring_waker = ring_waker;
        if state.request.is_some() {
            return false;
        }
        if let Some(requested_at) = state.requested_at {
            if now.saturating_duration_since(requested_at) < quiet {
                return false;
            }
        }

        state.steady_waiting = true;
        true
    }

    /// Ends the Store's steady wait, after which a submit wakes only the Store's thread.
    pub(crate) fn steady_wait_ends(&self) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(state.steady_waiting);
        state.steady_waiting = false;
    }

    /// Whether the Store is in its steady wait.
    #[cfg(test)]
    pub(crate) fn steady_waiting(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .steady_waiting
    }

    /// Leaves where a consumer can reach it what ends the Store's wait on its ring.
    pub(crate) fn set_ring_waker(&self, ring_waker: Option<Arc<RingWaker>>) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ring_waker = ring_waker;
    }

    pub(crate) fn requested(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .request
            .is_some()
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(crate) fn new() -> Self {
        Self::reading_refusals(Arc::new(AtomicBool::new(false)))
    }

    /// Queries whose askers read `budget_refused`, the flag of the Store's refused attempts.
    pub(crate) fn reading_refusals(budget_refused: Arc<AtomicBool>) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                sequence: AtomicU64::new(0),
                closed: AtomicBool::new(false),
                contexts: Arc::new(AtomicUsize::new(0)),
                budget_refused,
            }),
        }
    }

    pub(crate) fn handle(&self, thread: Thread) -> QueryHandle {
        QueryHandle {
            shared: Arc::clone(&self.shared),
            thread,
        }
    }

    /// Answers the query asked, and returns the second it asked for where the answer is that the
    /// launch has not read that second's processes yet, as a launch that reads none until the
    /// window shows again answers.
    pub(crate) fn serve(
        &self,
        held: &Held,
        coverage: Option<&CheckedCoverage>,
        budget: &Arc<ByteBudget>,
    ) -> Option<Observation> {
        self.serve_awaiting(held, coverage, budget, Awaiting::NotYet)
    }

    /// Answers the query asked, unless it asks for a second whose processes the launch has not
    /// read yet, which this returns while the question waits in place for the serve after the
    /// launch reads them, so the asker takes its answer then rather than at its next question.
    pub(crate) fn serve_reading_ahead(
        &self,
        held: &Held,
        coverage: Option<&CheckedCoverage>,
        budget: &Arc<ByteBudget>,
    ) -> Option<Observation> {
        self.serve_awaiting(held, coverage, budget, Awaiting::InPlace)
    }

    fn serve_awaiting(
        &self,
        held: &Held,
        coverage: Option<&CheckedCoverage>,
        budget: &Arc<ByteBudget>,
        awaiting: Awaiting,
    ) -> Option<Observation> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, request)) = &state.request {
            if let QuerySelection::FollowLatestAfter(key) = request.selection {
                // The asker shows what the Store holds, so the question waits in place for a
                // later serve, which a submit, a cancel or a close may replace or answer first.
                if key == QueryKey::of(held) {
                    return None;
                }
            }
        }
        let (token, request) = state.request.take()?;
        assert!(state.in_flight.is_none());
        state.in_flight = Some(token);
        drop(state);
        let built = super::build(
            held,
            coverage,
            &request,
            budget,
            &self.shared.contexts,
            || {
                if self.shared.closed.load(Ordering::Acquire) {
                    return false;
                }

                self.shared.sequence.load(Ordering::Acquire) == token.sequence
            },
        );
        self.serve_awaiting_reply(token, request, built, awaiting)
    }

    /// Replies to the question `built` answers, unless a supersession or a close came first, and
    /// returns the second it awaits, where the launch has not read that second's processes.
    fn serve_awaiting_reply(
        &self,
        token: QueryToken,
        request: QueryRequest,
        built: Option<super::Built>,
        awaiting: Awaiting,
    ) -> Option<Observation> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(state.in_flight.take(), Some(token));
        let awaited = match built {
            Some(super::Built::Awaits(awaited)) => Some(awaited),
            Some(super::Built::Answer(_)) | None => None,
        };
        if self.shared.closed.load(Ordering::Acquire) {
            return awaited;
        }
        if self.shared.sequence.load(Ordering::Acquire) != token.sequence {
            return awaited;
        }

        assert!(state.reply.is_none());
        assert!(state.request.is_none());
        let outcome = match built {
            Some(super::Built::Answer(outcome)) => outcome,
            Some(super::Built::Awaits(_)) => match awaiting {
                Awaiting::InPlace => {
                    state.request = Some((token, request));
                    return awaited;
                }
                Awaiting::NotYet => QueryOutcome::NeedsLoad(super::QueryNeedsLoad::AppsPending),
            },
            None => unreachable!("only supersession or producer closure cancels a build"),
        };
        state.reply = Some(QueryReply { token, outcome });
        announce_reply(state);

        awaited
    }

    pub(crate) fn close(&self) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shared.closed.swap(true, Ordering::AcqRel) {
            return;
        }

        let token = state
            .request
            .take()
            .map(|(token, _request)| token)
            .or(state.in_flight)
            .or_else(|| state.reply.as_ref().map(|reply| reply.token));
        state.reply = None;
        if let Some(token) = token {
            if self.shared.sequence.load(Ordering::Acquire) == token.sequence {
                state.reply = Some(QueryReply {
                    token,
                    outcome: QueryOutcome::Unavailable(QueryUnavailable::Closed),
                });
                announce_reply(state);
            }
        }
    }
}

/// Tells the consumer an answer landed, with the lock let go, since the consumer's call takes a
/// lock of its own under which it reads whether an answer waits.
fn announce_reply(state: MutexGuard<'_, State>) {
    let replied = state.replied.clone();
    drop(state);
    if let Some(replied) = replied {
        replied();
    }
}

impl QueryHandle {
    /// Whether the Store's byte budget refused what the Store must read next, so it shows no
    /// newer readings until the bytes it asked for come free.
    #[must_use]
    pub fn budget_refused(&self) -> bool {
        self.shared.budget_refused.load(Ordering::Acquire)
    }

    /// Replaces work not yet started and drops any answer the consumer did not take.
    pub fn submit(&self, request: QueryRequest) -> Result<QueryToken, QuerySubmitError> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(QuerySubmitError::Closed);
        }
        let sequence = self
            .shared
            .sequence
            .load(Ordering::Acquire)
            .checked_add(1)
            .ok_or(QuerySubmitError::SequenceExhausted)?;
        self.shared.sequence.store(sequence, Ordering::Release);
        let token = QueryToken {
            epoch: request.epoch,
            sequence,
        };
        state.reply = None;
        state.request = Some((token, request));
        state.requested_at = Some(Instant::now());
        drop(state);
        self.thread.unpark();
        // A Store in its steady wait waits on its ring, which an unpark does not end. One that
        // begins it after the request is in place finds the request and does not.
        self.shared.wake_steady_ring();

        Ok(token)
    }

    /// Ends the Store's wait on its ring, for a request whose page shows nothing until answered.
    /// A refusal leaves the request to the end of that wait. The wake reaches every reader of the
    /// ring, so a request that only refreshes a page leaves the Store to its own pace.
    pub fn wake_store(&self) {
        self.shared.wake_ring();
    }

    /// Cancels pending and in-flight work while leaving contexts already displayed usable.
    pub fn cancel(&self) -> Result<(), QuerySubmitError> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(QuerySubmitError::Closed);
        }
        let sequence = self
            .shared
            .sequence
            .load(Ordering::Acquire)
            .checked_add(1)
            .ok_or(QuerySubmitError::SequenceExhausted)?;
        self.shared.sequence.store(sequence, Ordering::Release);
        state.request = None;
        state.reply = None;

        Ok(())
    }

    #[must_use]
    pub fn pending(&self) -> bool {
        let state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.request.is_some() {
            return true;
        }
        if state.in_flight.is_some() {
            return true;
        }

        state.reply.is_some()
    }

    /// Calls `replied` on the Store's thread each time an answer lands, in place of any earlier
    /// call, so a consumer waiting on a condition of its own can end that wait.
    pub fn on_reply(&self, replied: impl Fn() + Send + Sync + 'static) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replied = Some(Arc::new(replied));
    }

    /// Whether an answer waits to be taken.
    #[must_use]
    pub fn answered(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reply
            .is_some()
    }

    #[must_use]
    pub fn take(&self) -> Option<QueryReply> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reply
            .take()
    }

    #[must_use]
    pub fn contexts_held(&self) -> usize {
        self.shared.contexts.load(Ordering::Acquire)
    }
}

impl Drop for Queries {
    fn drop(&mut self) {
        self.close();
    }
}
