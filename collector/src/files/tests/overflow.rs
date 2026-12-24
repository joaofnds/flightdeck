//! Live sweeps between a synthetic exec and its exit. The lifetime and
//! process usage belong to the controlled child. Only the notifications are replayed.
use super::*;
use crate::tracker::EventObservation;
use crate::tracker::tests::replay::{BLOCK, Capture};
use recording_files::second::ProcessIdentity as Identity;

pub(crate) const TOTAL: usize = 21_282;
pub(crate) const IMAGE: u32 = 2;

pub(crate) struct Replay {
    fill: SecondFill,
    capture: Capture,
    page: Second,
    last_tick: u64,
}

impl Replay {
    pub(crate) fn new(last_tick: u64) -> Self {
        Self {
            fill: fill(),
            capture: Capture::new(),
            page: Second::new(),
            last_tick,
        }
    }

    pub(crate) fn sweep(
        &mut self,
        sample: &mut Second,
        identity: Identity,
        usage: Usage,
        observe: impl FnOnce(&Second),
        mut write: impl FnMut(&Second, &Second),
    ) {
        let pid = identity.pid;
        let image = creation(identity.unique_id, identity.pid_version);
        let mut live = process(pid, 0);
        live.usage = usage;
        let mut input = TickRead::default()
            .live(live, measured(image, IMAGE))
            .swept(pid);
        input.swept[0].events_admitted = BLOCK + 1;
        let read = input.as_read();
        let Self {
            fill,
            capture,
            page,
            last_tick,
        } = self;
        page.tick = sample.tick;
        let tick = sample.tick.tick;
        let number = |reference: ProgramReference| reference.number();
        sample.processes.clear();
        fill.begin_sweep(sample, &read, tick, &number);
        assert_eq!(sample.processes[0].identity, identity);
        let mut observe = Some(observe);
        for index in 1..=TOTAL {
            if index == BLOCK + 2 {
                observe.take().unwrap()(sample);
            }
            let sequence = usize::try_from(tick - 1).unwrap() * TOTAL + index;
            let exit = (tick == *last_tick && index == TOTAL).then_some(sample.tick.awake_ns);
            capture.push(notification(sequence, pid, image, usage, exit));
            if capture.full() || index == TOTAL {
                capture.drain(index == TOTAL, |records| {
                    fill.receive_staged(page, &read, tick, records, &number)
                        .unwrap();
                });
                assert!(page.processes.is_empty());
                write(sample, page);
                page.clear();
            }
        }
        fill.finish_sweep(&read, tick, &number);
    }
}

fn notification(
    index: usize,
    pid: i32,
    image: ProcessCreation,
    usage: Usage,
    exit: Option<u64>,
) -> EventObservation {
    let (event, creation) = if index == BLOCK {
        let prior = creation(image.unique_id, image.pid_version.checked_sub(1).unwrap());
        (
            Event::Start {
                pid,
                coalition: None,
            },
            EventCreation::Program(measured(prior, 1), None),
        )
    } else if index == BLOCK + 1 {
        (
            Event::Exec { pid },
            EventCreation::Program(measured(image, IMAGE), None),
        )
    } else if let Some(awake_ns) = exit {
        let source = crate::tracker::ExitSource {
            creation: Ok(image),
            watched_unique_id: Some(image.unique_id),
            parent: None,
            overflow: crate::processes::UsageOverflow::default(),
            exit_awake_ns: Ok(awake_ns.max(usage.awake_ns_at_start + 1)),
        };
        (
            Event::Exit {
                pid,
                last: Ok(usage),
                noticed: Noticed::OnExit,
            },
            EventCreation::Exit(source),
        )
    } else {
        let other = i32::try_from(index).unwrap();
        return Event::Start {
            pid: if other >= pid { other + 1 } else { other },
            coalition: None,
        }
        .into();
    };
    EventObservation {
        event,
        identity: EventIdentity { pid, creation },
    }
}
