use super::*;

const MINUTE_BYTES_MAX: usize = 8 * 1024 * 1024;
const TICK_PROCESSES_MAX: i32 = 12_000;

struct Files {
    rows: Vec<u8>,
    count: u32,
}

/// Open files whose rows take `size` bytes, as few as the longest paths allow, since a list ends at
/// 8,192 numbers.
fn files(size: usize) -> Files {
    const PATH_OFFSET: usize = 19;
    const PATH_BYTES_MAX: usize = 1024;

    let count = size.div_ceil(PATH_OFFSET + PATH_BYTES_MAX);
    let mut rows = Vec::with_capacity(size);
    for number in 0..count {
        let length = size / count + usize::from(number < size % count); // Floors, then rounds up.
        let detail = Detail::File {
            path: &vec![b'a'; length - PATH_OFFSET],
            device: 42,
            inode: 9,
        };
        assert!(rows::append(
            &mut rows,
            size,
            i32::try_from(number).unwrap(),
            detail
        ));
    }
    assert_eq!(rows.len(), size);

    Files {
        rows,
        count: u32::try_from(count).unwrap(),
    }
}

fn save(store: &mut Store, files: &Files) -> Result<(), Error> {
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &[Observation {
            identity: PROCESS,
            coverage: Coverage {
                listed: files.count,
                ..Coverage::default()
            },
            count: files.count,
            rows: &files.rows,
        }],
    };

    store.save_minute(&store.enroll()?, &at(2), &[sample])
}

/// The most a list may take, from what a minute writes around a small one.
fn list_bytes_max() -> usize {
    const SMALL: usize = 100;

    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save(&mut store, &files(SMALL)).unwrap();
    drop(store);

    MINUTE_BYTES_MAX - (saved_at(&scratch.0, FIRST.first_ns).len() - SMALL)
}

#[test]
fn a_minute_that_fills_its_bound_is_saved() {
    // Save one list of open files that brings the minute to its bound exactly.
    let filling = files(list_bytes_max());
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();

    let saved = save(&mut store, &filling);

    assert_eq!(saved, Ok(()));
}

#[test]
fn a_minute_a_byte_past_its_bound_is_refused_as_full() {
    // Save one list of open files that takes the minute one byte past its bound.
    let excessive = files(list_bytes_max() + 1);
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();

    let saved = save(&mut store, &excessive);

    assert_eq!(saved, Err(Error::Full));
}

/// Saves one tick of `count` processes that hold no open file, and looks the last one up.
fn save_and_find_last_of(count: i32) -> Result<ProcessIdentity, Error> {
    let identity = |pid| ProcessIdentity {
        pid,
        unique_id: u64::from(pid.unsigned_abs()),
        ..PROCESS
    };
    let processes: Vec<_> = (1..=count)
        .map(|pid| Observation {
            identity: identity(pid),
            coverage: Coverage::default(),
            count: 0,
            rows: &[],
        })
        .collect();
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    };
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1))?;
    store.save_minute(&store.enroll()?, &at(2), &[sample])?;

    let last = identity(count);
    store.lookup_interval(&at(2), PLACE, last, SECOND, |_, _| unreachable!())?;
    Ok(last)
}

#[test]
fn a_tick_of_as_many_processes_as_its_bound_reads_back() {
    // Save the most processes one tick may hold and find the last of them.
    let found = save_and_find_last_of(TICK_PROCESSES_MAX).map(|last| last.pid);

    assert_eq!(found, Ok(TICK_PROCESSES_MAX));
}

#[test]
fn a_tick_of_one_process_past_its_bound_is_refused_as_full() {
    // Save one process more than one tick may hold.
    let found = save_and_find_last_of(TICK_PROCESSES_MAX + 1);

    assert_eq!(found, Err(Error::Full));
}
