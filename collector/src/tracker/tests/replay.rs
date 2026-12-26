use super::super::{
    EVENTS_PER_TICK_MAX, Event, EventObservation, Noticed, Tracker, staging, stream,
};
use crate::processes::Unreadable;

pub(crate) use stream::BLOCK_EVENTS as BLOCK;

const _: () = assert!(BLOCK == recording_files::read::incident::TRIAL_PAGE_EVENTS);

// Inject only the observations. The ordinary tracker owns admission, the sample
// prefix, sequence numbers and the single block passed back after each read.
pub(crate) struct Capture {
    tracker: Tracker,
    blocks: stream::Blocks,
    through: u64,
    count: usize,
}

impl Capture {
    pub(crate) fn new() -> Self {
        let (capture, blocks) = stream::channel(1).unwrap();
        Self {
            tracker: isolated(Some(capture)),
            blocks,
            through: 0,
            count: 0,
        }
    }

    pub(crate) fn push(&mut self, input: EventObservation) {
        assert!(self.count < BLOCK);
        admit(&mut self.tracker, input);
        self.count += 1;
    }

    pub(crate) fn full(&self) -> bool {
        self.count == BLOCK
    }

    pub(crate) fn drain(&mut self, last: bool, take: impl FnOnce(staging::Records<'_>)) {
        if last {
            let interval = self.tracker.end_interval().unwrap().unwrap();
            assert_eq!(
                interval.through,
                self.through + crate::u64_from_usize(self.count)
            );
            self.tracker.drain_observations().for_each(drop);
        }
        self.blocks
            .try_read(|first, records| {
                assert_eq!(first, self.through + 1);
                assert_eq!(records.lengths.len(), self.count);
                self.through += crate::u64_from_usize(self.count);
                take(records);
            })
            .unwrap()
            .unwrap();
        self.count = 0;
    }
}

pub(super) fn check_burst(total: usize, dropped: &[u64; 3]) {
    let mut capture = Capture::new();
    let mut expected = burst(total);
    let mut retained = 0;

    let before = capture.tracker.counts();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        for (index, input) in burst(total).enumerate() {
            capture.push(input);
            if capture.full() || index + 1 == total {
                if index + 1 == total {
                    let prefix = capture.tracker.observations();
                    assert_eq!(prefix.len(), EVENTS_PER_TICK_MAX);
                    for (kept, input) in prefix.iter().zip(burst(EVENTS_PER_TICK_MAX)) {
                        assert_eq!(*kept, input);
                    }
                }
                capture.drain(index + 1 == total, |records| {
                    assert_eq!(records.lengths.len(), BLOCK.min(total - retained));
                    records
                        .visit(|output| {
                            assert_eq!(output, &expected.next().unwrap());
                            retained += 1;
                        })
                        .unwrap();
                });
            }
        }
    });

    let counts = capture.tracker.counts().since(&before);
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

// Start before the first host listing. Only replayed observations may reach
// either sink, even if a real process happens to use one of the fixture PIDs.
pub(crate) fn isolated(capture: Option<stream::Capture>) -> Tracker {
    Tracker::allocate(
        crate::clock::Timebase::read().unwrap(),
        std::time::Duration::from_secs(1),
        super::Limits {
            process_limit: 12_000,
            events_per_tick_max: EVENTS_PER_TICK_MAX,
        },
        capture,
    )
    .unwrap()
}

pub(crate) fn admit(tracker: &mut Tracker, input: EventObservation) {
    let first = tracker.events.len();
    let room = tracker.batch_room();
    let kind = super::EventKind::of(&input.event);
    super::record(
        &mut tracker.events,
        room,
        &mut tracker.counts,
        &mut tracker.event_scratch,
        kind,
        |event| {
            *event = input;
            Ok(())
        },
    )
    .unwrap();
    tracker.batch_complete(first).unwrap();
}
