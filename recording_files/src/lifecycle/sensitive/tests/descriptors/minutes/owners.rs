use super::*;

const REPLACEMENT: ProcessIdentity = ProcessIdentity {
    unique_id: 48,
    ..PROCESS
};

#[test]
fn a_tick_refuses_a_second_list_of_one_process() {
    refuses_beside_process(PROCESS);
}

#[test]
fn a_tick_refuses_two_processes_at_one_pid() {
    refuses_beside_process(REPLACEMENT);
}

#[test]
fn a_tick_refuses_one_unique_id_at_two_pids() {
    refuses_beside_process(ProcessIdentity {
        unique_id: PROCESS.unique_id,
        ..OTHER
    });
}

#[test]
fn a_saved_tick_that_repeats_a_list_refuses_the_whole_minute() {
    // The last tick holds the third list and the second. Name the third twice.
    damaged(|bytes| name_last_list(bytes, 2));
}

#[test]
fn a_saved_tick_with_two_lists_of_one_process_refuses_the_whole_minute() {
    // The first list belongs to the process whose later list the tick already holds.
    damaged(|bytes| name_last_list(bytes, 0));
}

#[test]
fn a_pid_reused_between_ticks_and_a_process_that_returns_keep_their_own_lists() {
    // Give the pid to another process for one tick, then bring the first back with its old list.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let processes = [
        observation(PROCESS, MARKER, &mut before),
        observation(REPLACEMENT, NEW, &mut after),
    ];
    let samples = [(2, 1, &[0]), (3, 2, &[1]), (4, 3, &[0])].map(|(tick, second, indexes)| {
        let time = second * SECOND;
        IndexedSample {
            sample: Sample {
                place: Place { tick, ..PLACE },
                sampled_ns: time,
                interval: Interval {
                    first_ns: time + 5,
                    last_ns: time + 12,
                },
                processes: &processes,
            },
            indexes,
        }
    });

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(4), &samples, || {
            Ok(4 * SECOND)
        })
        .unwrap();

    assert_eq!(paths(&mut store, 2, PROCESS), [MARKER]);
    assert_eq!(paths(&mut store, 3, REPLACEMENT), [NEW]);
    assert_eq!(paths(&mut store, 4, PROCESS), [MARKER]);
}

fn refuses_beside_process(second: ProcessIdentity) {
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let processes = [
        observation(PROCESS, MARKER, &mut before),
        observation(second, NEW, &mut after),
    ];
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    };

    let result = store.save_minute(&store.enroll().unwrap(), &at(4), &[sample]);

    assert_eq!(result, Err(Error::Damaged));
}

fn name_last_list(bytes: &mut [u8], ordinal: u32) {
    let start = bytes.len() - 25;
    bytes[start..start + 4].copy_from_slice(&ordinal.to_le_bytes());
}

fn paths(store: &mut Store, tick: u64, identity: ProcessIdentity) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    store
        .lookup_interval(
            &at(4),
            Place { tick, ..PLACE },
            identity,
            (tick - 1) * SECOND,
            |_, detail| {
                let Detail::File { path, .. } = detail else {
                    unreachable!("the store holds files alone")
                };
                found.push(path.to_vec());
            },
        )
        .unwrap();
    found
}
