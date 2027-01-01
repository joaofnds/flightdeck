//! Synthetic observations for the recording replay. No native scanner is constructed.
use super::queue::{Saves, Writer};
use super::{Choices, Coverage, Destination, Interval, SECOND_NS, Snapshot, Source, Store};
use crate::descriptors::selection::Selection;
use crate::descriptors::{BYTES, Control, Detail, Pending, Span, place_of};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::minutes::{History, PROCESSES_MAX};
use recording_files::read::Place;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second, Tick};
use std::path::Path;
use std::sync::Arc;

pub(crate) struct Histories {
    selection: Selection,
    observed: Option<Tick>,
    pending: Vec<Snapshot<()>>,
    confirmed: Vec<Snapshot>,
    files: Vec<u8>,
    network: Vec<u8>,
    writers: Option<[Writer; 2]>,
}

impl Histories {
    pub(crate) fn new(root: &Path, save: bool) -> Self {
        Self {
            selection: Selection::new(1),
            observed: None,
            pending: Vec::with_capacity(PROCESSES_MAX),
            confirmed: Vec::with_capacity(PROCESSES_MAX),
            files: Vec::with_capacity(BYTES),
            network: Vec::with_capacity(BYTES),
            writers: save.then(|| new_writers(root)),
        }
    }

    pub(crate) fn observe(&mut self, second: &Second, live: usize) {
        assert!(self.observed.is_none());
        assert!(self.selection.sample(1, [3; 16], second));
        assert_eq!(self.selection.processes.len(), live);
        assert!((1..=PROCESSES_MAX).contains(&live));

        self.observed = Some(second.tick);
        self.files.clear();
        self.network.clear();
        let sampled_ns = second.tick.continuous_ns;
        for &identity in &self.selection.processes {
            let [file, listener] = descriptors(identity.unique_id, second.tick.tick);
            self.pending.push(Snapshot {
                place: (),
                identity,
                sampled_ns,
                interval: Interval {
                    first_ns: sampled_ns,
                    last_ns: sampled_ns + 5,
                },
                result: Ok(Coverage {
                    listed: 2,
                    ..Coverage::default()
                }),
                calls: None,
                files: observe_row(&mut self.files, file),
                network: observe_row(&mut self.network, listener),
            });
        }
    }

    pub(crate) fn confirm(&mut self, position: AppendPosition, second: &Second) {
        assert_eq!(self.observed.take(), Some(second.tick));
        assert_eq!(position.boot, 1);
        assert_eq!(position.run, [3; 16]);
        let place = place_of(position, second).unwrap();
        assert!(self.selection.identities(second));
        let captured = self.pending.iter().map(|row| &row.identity);
        assert!(captured.eq(&self.selection.processes));

        self.confirmed.clear();
        self.confirmed
            .extend(self.pending.drain(..).map(|row| row.locate(place)));
        let Some(writers) = &mut self.writers else {
            return;
        };

        if place.tick == 60 {
            for writer in &mut *writers {
                writer.start_save(&at(60)).unwrap();
            }
        }
        let [files, network] = writers;
        files.offer(&mut self.confirmed, &mut self.files, 0);
        network.offer(&mut self.confirmed, &mut self.network, 0);
        for row in &self.confirmed {
            assert_eq!(row.files.gap, None);
            assert_eq!(row.network.gap, None);
        }

        // Pace the synthetic clock until the save. The last three ticks fit
        // in the handoff slots even while both saves are outstanding.
        if place.tick < 60 {
            for writer in writers {
                drop(writer.pause());
            }
        }
    }

    pub(crate) fn finish(self) {
        assert!(self.observed.is_none());
        let Some(mut writers) = self.writers else {
            return;
        };

        for writer in &mut writers {
            writer.finish_save().unwrap();
            writer.start_save(&at(64)).unwrap();
        }
        for writer in &mut writers {
            writer.finish_save().unwrap();
        }
    }
}

pub(crate) fn check(history: &History, place: Place, identity: ProcessIdentity, saved: bool) {
    let expected = descriptors(identity.unique_id, place.tick);
    let sampled_ns = place.tick * SECOND_NS;

    for (source, (number, detail)) in [Source::Files, Source::Network].into_iter().zip(expected) {
        let mut seen = 0;
        let result = history
            .lookup(
                source,
                || Ok(at(64)),
                place,
                identity,
                sampled_ns,
                |actual, row| {
                    assert_eq!(actual, number);
                    assert!(row == detail);
                    seen += 1;
                },
            )
            .unwrap();
        if !saved {
            assert!(result.is_none());
            assert_eq!(seen, 0);
            continue;
        }
        let (reading, witness) = result.unwrap();
        witness.check(reading.interval, || Ok(at(64))).unwrap();
        assert_eq!(seen, 1);
        assert_eq!(reading.count, 1);
        assert_eq!(reading.coverage.listed, 2);
    }
}

fn new_writers(root: &Path) -> [Writer; 2] {
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: true,
    }));
    let saves = Arc::new(Saves::default());

    [Source::Files, Source::Network].map(|source| {
        let store = Store::start_minutes(root, source, 1, &at(1)).unwrap();
        let destination = Destination {
            enrollment: store.enroll_minutes().unwrap(),
            store,
            next: 0,
        };

        Writer::start(
            destination,
            Arc::clone(&control),
            Arc::clone(&saves),
            SECOND_NS,
            || Some(at(64).continuous_ns),
        )
        .unwrap()
    })
}

fn observe_row(bytes: &mut Vec<u8>, (number, detail): (i32, Detail<'_>)) -> Span {
    let mut pending = Pending::at(bytes.len(), 0..0);
    pending.add(bytes, number, detail);
    let span = pending.finish(bytes, true);

    assert_eq!(span.count, 1);
    assert_eq!(span.gap, None);

    span
}

fn descriptors(owner: u64, tick: u64) -> [(i32, Detail<'static>); 2] {
    let file = Detail::File {
        path: b"/fixture/open",
        device: u32::try_from(owner).unwrap(),
        inode: tick,
    };
    let listener = Detail::Internet {
        local: (
            [127, 0, 0, u8::try_from(tick).unwrap()],
            10_000 + u16::try_from(owner).unwrap(),
        )
            .into(),
        peer: None,
        transport: 6,
        state: Some(1),
    };

    [(3, file), (4, listener)]
}

fn at(second: u64) -> ClockReading {
    ClockReading {
        boot: 1,
        continuous_ns: second * SECOND_NS,
        wall_ns: second * SECOND_NS,
    }
}
