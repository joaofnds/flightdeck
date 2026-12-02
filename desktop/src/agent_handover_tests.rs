use std::time::Duration;

use super::{ASK_INTERVAL, Asking, HANDOVER_LIMIT, Reply, hand_over};

/// An agent that replies to the request it hears as its `replying_at`th, or never. Each wait
/// takes `wait`, which a real run loop may end early.
struct FakeAgent {
    asks: u32,
    replying_at: Option<(u32, Reply)>,
    wait: Duration,
}

impl FakeAgent {
    fn replying_at(replying_at: Option<(u32, Reply)>) -> Self {
        Self {
            asks: 0,
            replying_at,
            wait: ASK_INTERVAL,
        }
    }
}

impl Asking for FakeAgent {
    fn ask(&mut self) {
        self.asks += 1;
    }

    fn reply_within(&mut self, _limit: Duration) -> Option<Reply> {
        self.replying_at
            .and_then(|(ask, reply)| (self.asks >= ask).then_some(reply))
    }

    fn waited(&self) -> Duration {
        self.wait.saturating_mul(self.asks)
    }
}

#[test]
fn the_opened_app_asks_again_until_the_agent_replies() {
    // Goal: a request posted before the agent listens is not lost, since the app asks again.
    // Method: hand over to an agent that replies only to the third request.
    let mut agent = FakeAgent::replying_at(Some((3, Reply::Shown)));

    let reply = hand_over(&mut agent);

    assert_eq!(reply, Some(Reply::Shown));
    assert_eq!(agent.asks, 3);
}

#[test]
fn a_failed_reply_ends_the_handover() {
    // Goal: an agent that could not open its window ends the wait at once.
    // Method: hand over to an agent that replies failed to the first request.
    let mut agent = FakeAgent::replying_at(Some((1, Reply::Failed)));

    let reply = hand_over(&mut agent);

    assert_eq!(reply, Some(Reply::Failed));
}

#[test]
fn an_agent_that_never_replies_ends_the_handover_at_its_limit() {
    // Goal: the opened app never waits past the handover's limit.
    // Method: hand over to an agent that never replies, each wait its whole interval.
    let mut agent = FakeAgent::replying_at(None);

    let reply = hand_over(&mut agent);

    assert_eq!(reply, None);
    assert_eq!(agent.waited(), HANDOVER_LIMIT);
}

#[test]
fn waits_that_end_early_still_bound_the_asks() {
    // Goal: a run loop that keeps returning at once never makes the opened app ask without
    // bound.
    // Method: hand over to an agent that never replies, each wait a millisecond.
    let mut agent = FakeAgent {
        wait: Duration::from_millis(1),
        ..FakeAgent::replying_at(None)
    };

    let reply = hand_over(&mut agent);

    assert_eq!(reply, None);
    assert_eq!(agent.asks, 600);
}
