use super::super::{Counts, EVENTS_PER_TICK_MAX, Event, EventObservation, Noticed, staging};
use super::record_event;
use crate::processes::Unreadable;

pub(crate) use recording_files::read::incident::TRIAL_PAGE_EVENTS as BLOCK;

pub(crate) struct Capture {
    events: Vec<EventObservation>,
    counts: Counts,
    lengths: Vec<u8>,
    bytes: Vec<u8>,
}

impl Capture {
    pub(crate) fn new() -> Self {
        Self {
            events: Vec::with_capacity(BLOCK),
            counts: Counts::default(),
            lengths: Vec::with_capacity(BLOCK),
            bytes: Vec::with_capacity(BLOCK * staging::BYTES_MAX),
        }
    }

    pub(crate) fn push(&mut self, input: EventObservation) {
        assert!(self.events.len() < BLOCK);
        record_event(&mut self.events, &mut self.counts, input);
    }

    pub(crate) fn full(&self) -> bool {
        self.events.len() == BLOCK
    }

    pub(crate) fn drain(&mut self) -> staging::Records<'_> {
        assert_eq!(self.counts, Counts::default());
        self.lengths.clear();
        self.bytes.clear();
        let mut record = [0; staging::BYTES_MAX];
        for observation in self.events.drain(..) {
            let length =
                staging::encode_into(&observation.event, &observation.identity, &mut record)
                    .unwrap();
            self.lengths.push(u8::try_from(length).unwrap());
            self.bytes.extend_from_slice(&record[..length]);
        }

        staging::Records {
            lengths: &self.lengths,
            bytes: &self.bytes,
        }
    }
}

pub(super) fn check_burst(total: usize, dropped: &[u64; 3]) {
    let mut tick = Vec::with_capacity(EVENTS_PER_TICK_MAX);
    let mut counts = Counts::default();
    let mut capture = Capture::new();
    let mut expected = burst(total);
    let mut retained = 0;

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for input in burst(total) {
            record_event(&mut tick, &mut counts, input);
        }
        assert!(tick.drain(..).eq(burst(EVENTS_PER_TICK_MAX)));

        for (index, input) in burst(total).enumerate() {
            capture.push(input);
            if capture.full() || index + 1 == total {
                let records = capture.drain();
                assert_eq!(records.lengths.len(), BLOCK.min(total - retained));
                records
                    .visit(|output| {
                        assert_eq!(output, &expected.next().unwrap());
                        retained += 1;
                    })
                    .unwrap();
            }
        }
    });

    let [starts, execs, exits] = *dropped;
    assert_eq!(counts.dropped_starts, starts);
    assert_eq!(counts.dropped_execs, execs);
    assert_eq!(counts.dropped_exits, exits);
    assert_eq!(retained, total);
    assert_eq!(calls, 0);
}

fn burst(total: usize) -> impl Iterator<Item = EventObservation> {
    let lifetimes = i32::try_from(total.div_ceil(3)).unwrap();
    (1..=lifetimes)
        .flat_map(|pid| {
            [
                Event::Start {
                    pid,
                    coalition: None,
                },
                Event::Exec { pid },
                Event::Exit {
                    pid,
                    last: Err(Unreadable::Gone),
                    noticed: Noticed::OnExit,
                },
            ]
        })
        .take(total)
        .map(EventObservation::from)
}
