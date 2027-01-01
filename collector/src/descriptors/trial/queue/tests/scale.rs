use super::*;
use crate::descriptors::selection::Selection;
use recording_files::lifecycle::AppendPosition;
use recording_files::second::{
    Attribution, EventKind, ExitNoticed, PROCESS_READINGS, Second, SecondEvent, SecondProcess,
    Usage,
};

const LIVE: u64 = 915;
const REPLACED: u64 = 14;

#[test]
fn one_large_tick_can_use_more_than_the_average_process_budget() {
    // All 12,000 identities are synthetic. Recover the last one from disk.
    let mut files = Writer::start(
        file_destination("large-tick"),
        Arc::new(Control::new(Choices {
            files: true,
            network: false,
        })),
        Arc::default(),
        SECOND_NS,
        || Some(at(120).continuous_ns),
    )
    .unwrap();
    let mut bytes = Vec::with_capacity(BYTES);
    let mut scans = (0..12_000)
        .map(|index| {
            let mut process = identity(index);
            process.pid = 100 + i32::try_from(index).unwrap();
            scan(60, process, Source::Files, &mut bytes)
        })
        .collect::<Vec<_>>();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        files.offer(&mut scans, &mut bytes, 0);
    });
    assert_eq!(calls, 0);
    files.start_save(&at(120)).unwrap();
    files.finish_save().unwrap();
    drop(files);

    let root = scratch::directory().join("large-tick");
    let mut store =
        Store::open_minutes(&root, Source::Files, 1, &at(120), RetentionPeriod::DEFAULT).unwrap();
    let last = scans.last().unwrap();
    let reading = store
        .lookup_interval(
            &at(120),
            last.place,
            last.identity,
            last.sampled_ns,
            |_, row| assert!(row == detail(Source::Files, last.identity.unique_id)),
        )
        .unwrap();
    assert_eq!(reading.count, 1);
}

#[test]
fn six_busy_ticks_survive_a_stalled_save() {
    // Queue more than 4,096 observations while the previous save holds
    // the writer. Reopen and check the last process of every tick.
    let mut files = Writer::start(
        file_destination("six-busy-ticks"),
        Arc::new(Control::new(Choices {
            files: true,
            network: false,
        })),
        Arc::default(),
        SECOND_NS,
        || Some(at(120).continuous_ns),
    )
    .unwrap();
    let mut bytes = shared_file();
    files.offer(&mut [tick(59, 0..bytes.len())], &mut bytes, 0);
    let release = files.pause();
    files.start_save(&at(60)).unwrap();
    let mut bytes = Vec::with_capacity(BYTES);

    for time in 60..66 {
        bytes.clear();
        let scans = (0..LIVE).map(|index| scan(time, identity(index), Source::Files, &mut bytes));
        let mut scans = scans.collect::<Vec<_>>();
        let calls = crate::allocator_count::allocator_calls_in(|| {
            files.offer(&mut scans, &mut bytes, 0);
        });
        assert_eq!(calls, 0);
        assert_eq!(scans[0].files.gap, None, "tick {time}");
    }
    drop(release);
    files.finish_save().unwrap();
    files.start_save(&at(120)).unwrap();
    files.finish_save().unwrap();
    drop(files);

    let root = scratch::directory().join("six-busy-ticks");
    let mut store =
        Store::open_minutes(&root, Source::Files, 1, &at(120), RetentionPeriod::DEFAULT).unwrap();
    for time in 60..66 {
        check(&mut store, time, LIVE - 1);
    }
}

#[test]
fn four_full_ticks_still_fit_before_overflow() {
    // All processes hold the same four descriptors. Each queued tick
    // copies exactly 4 MiB. The writer can share the lists after draining.
    let mut files = Writer::start(
        file_destination("four-full-ticks"),
        Arc::new(Control::new(Choices {
            files: true,
            network: false,
        })),
        Arc::default(),
        SECOND_NS,
        || Some(at(120).continuous_ns),
    )
    .unwrap();
    let mut bytes = Vec::with_capacity(4096);
    let file = Detail::File {
        path: &[b'x'; 1005],
        device: 42,
        inode: 23,
    };
    for number in 3..7 {
        assert!(rows::append(&mut bytes, 4096, number, file));
    }
    assert_eq!(bytes.len() * PROCESSES, BYTES);
    let release = files.pause();
    for time in 60..64 {
        let mut scans = full_tick(time, bytes.len());
        for row in &mut scans {
            row.files.count = 4;
            row.result.as_mut().unwrap().listed = 4;
        }
        files.offer(&mut scans, &mut bytes, 0);
        assert!(!files.overflow);
    }
    let mut extra = shared_file();
    let mut last = tick(64, 0..extra.len());
    files.offer(std::slice::from_mut(&mut last), &mut extra, 0);
    assert_eq!(last.files.gap, Some(Gap::Full));
    assert!(extra.is_empty());
    drop(release);
    files.start_save(&at(120)).unwrap();
    assert_eq!(files.finish_save(), Err(SaveError::Gap(Gap::Full)));
    assert_eq!(files.queue.released.load(Ordering::Acquire), 4 * PROCESSES);
    drop(files);

    let root = scratch::directory().join("four-full-ticks");
    let mut store =
        Store::open_minutes(&root, Source::Files, 1, &at(120), RetentionPeriod::DEFAULT).unwrap();
    for time in 60..64 {
        let scans = full_tick(time, bytes.len());
        let last = scans.last().unwrap();
        let reading = store
            .lookup_interval(
                &at(120),
                last.place,
                last.identity,
                last.sampled_ns,
                |_, detail| assert!(detail == file),
            )
            .unwrap();
        assert_eq!(reading.count, 4);
    }
}

#[test]
fn a_busy_minute_keeps_both_histories_across_pid_reuse() {
    // Replace fourteen processes per tick, including one tick with 6,709 rows.
    // Only the synthetic descriptor source sees these identities.
    let root = scratch::directory().join("busy-minute");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: true,
    }));
    let saves = Arc::new(Saves::default());
    let mut writers = [Source::Files, Source::Network].map(|source| {
        let store = Store::start_minutes(&root, source, 1, &at(1)).unwrap();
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
            || Some(at(120).continuous_ns),
        )
        .unwrap()
    });

    record_minute(&mut writers);
    for writer in &mut writers {
        writer.start_save(&at(120)).unwrap();
        writer.finish_save().unwrap();
        assert_eq!(writer.queue.released.load(Ordering::Acquire), 54_900);
    }
    drop(writers);

    for source in [Source::Files, Source::Network] {
        let mut store =
            Store::open_minutes(&root, source, 1, &at(120), RetentionPeriod::DEFAULT).unwrap();
        check(&mut store, 60, 0);
        check(&mut store, 61, LIVE);
        check(&mut store, 90, 30 * REPLACED);
        check(&mut store, 119, LIVE + 59 * REPLACED - 1);
        let gone = tick(61, 0..0);
        assert_eq!(
            store.lookup_interval(
                &at(120),
                gone.place,
                identity(0),
                gone.sampled_ns,
                |_, _| unreachable!()
            ),
            Err(Error::Missing)
        );
    }
}

fn identity(index: u64) -> ProcessIdentity {
    ProcessIdentity {
        pid: 100 + i32::try_from(index % LIVE).unwrap(),
        unique_id: 1 + index,
        pid_version: 1,
        start_awake_ns: 1 + index,
    }
}

fn record_minute(writers: &mut [Writer; 2]) {
    let mut selection = Selection::new(1);
    let mut second = Second::new();
    let mut scans = Vec::with_capacity(usize::try_from(LIVE).unwrap());
    let mut bytes = Vec::with_capacity(BYTES);
    for time in 60..120 {
        let position = fill(&mut second, time);
        let calls = crate::allocator_count::allocator_calls_in(|| {
            let place = selection.select(position, &second).unwrap();
            assert_eq!(place, tick(time, 0..0).place);
        });
        assert_eq!(calls, 0);
        assert_eq!(selection.processes.len(), usize::try_from(LIVE).unwrap());
        let first = (time - 60) * REPLACED;
        for (offset, &process) in (0..LIVE).zip(&selection.processes) {
            let index = if offset < first {
                LIVE + offset
            } else {
                offset
            };
            assert_eq!(process, identity(index), "tick {time}");
        }
        for writer in &mut *writers {
            scans.clear();
            bytes.clear();
            for &process in &selection.processes {
                scans.push(scan(time, process, writer.source, &mut bytes));
            }
            let calls = crate::allocator_count::allocator_calls_in(|| {
                writer.offer(&mut scans, &mut bytes, 0);
            });
            assert_eq!(calls, 0);
            assert!(!writer.overflow, "tick {time}");
            // Drain the simulated second before advancing the synthetic clock.
            drop(writer.pause());
        }
    }
}

fn fill(second: &mut Second, time: u64) -> AppendPosition {
    second.tick.tick = time;
    second.tick.wall_ns = at(time).wall_ns;
    second.tick.continuous_ns = at(time).continuous_ns;
    second.processes.clear();
    second.events.clear();
    let first = (time - 60) * REPLACED;
    let exited = if time == 90 {
        6709 - LIVE
    } else {
        first.min(REPLACED)
    };
    for index in 0..exited {
        let mut old = identity(first.saturating_sub(REPLACED) + index);
        if index >= REPLACED {
            old.pid = 2000 + i32::try_from(index).unwrap();
            old.unique_id = 100_000 + index;
        }
        second.events.push(SecondEvent {
            number: index + 1,
            identity: old,
            kind: EventKind::Exit(ExitNoticed::OnExit),
            program: 0,
            exit: None,
        });
        second.processes.push(row(old));
    }
    second
        .processes
        .extend((first..first + LIVE).map(identity).map(row));

    AppendPosition {
        boot: 1,
        run: [3; 16],
        part: Some(0),
        tick: time,
    }
}

fn row(identity: ProcessIdentity) -> SecondProcess {
    SecondProcess {
        identity,
        program: 0,
        attribution: Attribution::App,
        usage: Usage::read([0; PROCESS_READINGS]),
    }
}

fn detail(source: Source, owner: u64) -> Detail<'static> {
    match source {
        Source::Files => Detail::File {
            path: b"/fixture/open",
            device: 42,
            inode: owner,
        },
        Source::Network => Detail::Internet {
            local: ([127, 0, 0, 1], 10_000 + u16::try_from(owner).unwrap()).into(),
            peer: None,
            transport: 6,
            state: Some(1),
        },
    }
}

fn scan(time: u64, process: ProcessIdentity, source: Source, bytes: &mut Vec<u8>) -> Snapshot {
    let start = bytes.len();
    assert!(rows::append(
        bytes,
        BYTES,
        3,
        detail(source, process.unique_id)
    ));
    let mut snapshot = tick(time, 0..0);
    snapshot.identity = process;
    snapshot.files.count = 0;
    let span = snapshot.span_mut(source);
    span.count = 1;
    span.bytes = start..bytes.len();

    snapshot
}

fn check(store: &mut Store, time: u64, index: u64) {
    let row = tick(time, 0..0);
    let owner = identity(index);
    let expected = detail(store.source(), owner.unique_id);
    let reading = store
        .lookup_interval(
            &at(120),
            row.place,
            owner,
            row.sampled_ns,
            |number, value| {
                assert_eq!(number, 3);
                assert!(value == expected);
            },
        )
        .unwrap();

    assert_eq!(reading.count, 1);
}

#[test]
fn a_new_pid_never_evicts_the_unchanged_lists_of_its_neighbours() {
    // Two copies of the stable lists would exceed the 4 MiB pending budget.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    let bytes = [1; 2100];
    for time in 1..=3 {
        let rows = (0..PROCESSES)
            .map(|index| {
                let mut row = tick(time, 0..bytes.len());
                let extra = usize::from(index == PROCESSES - 1 && time > 1);
                row.identity.pid += i32::try_from(index + extra).unwrap();
                row.identity.unique_id += u64::try_from(index + extra).unwrap();
                row
            })
            .collect::<Vec<_>>();
        assert!(slot.try_copy(Source::Files, &rows, &bytes));
        pending.append(&slot, || None);
        slot.clear();
    }
    assert_eq!(pending.data.indexes.len(), 3 * PROCESSES);
    assert_eq!(pending.data.bytes.len(), (PROCESSES + 1) * bytes.len());
}

#[test]
fn full_ticks_and_oversized_offers_leave_the_writer_ready_after_a_save() {
    // Fill every slot in pending storage, even though the worker drains
    // the handoff slots between offers. Never admit a partial tick.
    let mut files = Writer::start(
        file_destination("full"),
        Arc::new(Control::new(Choices {
            files: true,
            network: false,
        })),
        Arc::default(),
        SECOND_NS,
        || Some(at(121).continuous_ns),
    )
    .unwrap();
    let mut bytes = shared_file();
    let mut scans = Vec::with_capacity(PROCESSES + 1);
    for time in 50..=117 {
        scans.clear();
        for index in 0..PROCESSES {
            let mut row = tick(time, 0..bytes.len());
            row.identity.pid += i32::try_from(index).unwrap();
            row.identity.unique_id += u64::try_from(index).unwrap();
            scans.push(row);
        }
        files.offer(&mut scans, &mut bytes, 0);
        assert!(!files.overflow);
        drop(files.pause());
    }
    let mut extra = tick(118, 0..bytes.len());
    files.offer(std::slice::from_mut(&mut extra), &mut bytes, 0);
    assert_eq!(extra.files.gap, Some(Gap::Full));
    assert!(bytes.is_empty());
    files.start_save(&at(121)).unwrap();
    assert_eq!(files.finish_save(), Err(SaveError::Gap(Gap::Full)));
    assert_eq!(files.queue.released.load(Ordering::Acquire), pending::ROWS);

    let mut bytes = shared_file();
    let mut too_many = vec![tick(119, 0..bytes.len()); PROCESSES_MAX + 1];
    files.offer(&mut too_many, &mut bytes, 0);
    assert!(too_many.iter().all(|row| row.files.gap == Some(Gap::Full)));
    assert!(bytes.is_empty());
    let mut bytes = shared_file();
    let mut last = tick(120, 0..bytes.len());
    files.offer(std::slice::from_mut(&mut last), &mut bytes, 0);
    assert_eq!(last.files.gap, None);
    files.start_save(&at(121)).unwrap();
    assert_eq!(files.finish_save(), Err(SaveError::Gap(Gap::Full)));
    assert_eq!(
        files.queue.released.load(Ordering::Acquire),
        pending::ROWS + 1
    );
}
