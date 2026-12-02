use std::time::Duration;

use super::{ASKS_MAX, Asking, hand_over};

/// An agent that answers the request it hears as its `answering_at`th, or never.
struct FakeAgent {
    asks: u32,
    answering_at: Option<u32>,
}

impl Asking for FakeAgent {
    fn ask(&mut self) {
        self.asks += 1;
    }

    fn answered_within(&mut self, _limit: Duration) -> bool {
        self.answering_at.is_some_and(|ask| self.asks >= ask)
    }
}

#[test]
fn the_opened_app_asks_again_until_the_agent_answers() {
    // Goal: a request posted before the agent listens is not lost, since the app asks again.
    // Method: hand over to an agent that answers only the third request.
    let mut agent = FakeAgent {
        asks: 0,
        answering_at: Some(3),
    };

    let handed = hand_over(&mut agent);

    assert_eq!(handed, Ok(()));
    assert_eq!(agent.asks, 3);
}

#[test]
fn an_agent_that_never_answers_ends_the_handover_with_that_reason() {
    // Goal: the opened app never waits without bound for an agent that does not answer.
    // Method: hand over to an agent that never answers.
    let mut agent = FakeAgent {
        asks: 0,
        answering_at: None,
    };

    let handed = hand_over(&mut agent);

    assert_eq!(
        handed,
        Err("Flightdeck's agent did not show its window within 30 s".to_owned())
    );
    assert_eq!(agent.asks, ASKS_MAX);
}
