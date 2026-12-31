use super::owners::paths;
use super::*;
use crate::property_tests::Random;

/// The last tick of `save_returning` ends in a step, one entry and another step.
const LAST_STEP: usize = 12;
const LAST_ENTRY: usize = LAST_STEP + 25;
const FIRST_STEP: usize = LAST_ENTRY + 12;

/// One process replaces its file and then returns to the first, beside another that keeps its own.
fn save_returning(store: &mut Store) {
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let mut shared = Vec::with_capacity(128);
    let processes = [
        observation(PROCESS, MARKER, &mut before),
        observation(PROCESS, NEW, &mut after),
        observation(OTHER, SHARED, &mut shared),
    ];
    let samples = [(1, &[0, 2]), (2, &[1, 2]), (3, &[0, 2])]
        .map(|(second, indexes)| indexed(second, &processes, indexes));

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(4), &samples, &|| {
            Ok(4 * SECOND)
        })
        .unwrap();
}

fn indexed<'a>(
    second: u64,
    processes: &'a [Observation<'a>],
    indexes: &'a [u32],
) -> IndexedSample<'a> {
    let sampled_ns = second * SECOND;
    IndexedSample {
        sample: Sample {
            place: Place {
                tick: second + 1,
                ..PLACE
            },
            sampled_ns,
            interval: Interval {
                first_ns: sampled_ns + 7,
                last_ns: sampled_ns + 19,
            },
            processes,
        },
        indexes,
    }
}

/// Replaces the bytes that start `from_end` before the end of the minute.
fn put(bytes: &mut [u8], from_end: usize, fields: &[u32]) {
    let start = bytes.len() - from_end;
    for (index, field) in fields.iter().enumerate() {
        bytes[start + index * 4..][..4].copy_from_slice(&field.to_le_bytes());
    }
}

#[test]
fn a_process_nothing_changed_about_is_written_once() {
    // Goal: a second costs a minute what changed in it. Method: hold two processes for a whole
    // minute and count its bytes, a header and a step a tick beside one entry a process.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut own = Vec::with_capacity(128);
    let mut shared = Vec::with_capacity(128);
    let processes = [
        observation(PROCESS, MARKER, &mut own),
        observation(OTHER, SHARED, &mut shared),
    ];
    let entries: usize = processes
        .iter()
        .map(|process| 25 + 24 + 4 + process.rows.len())
        .sum();
    let samples: Vec<_> = (1..=59)
        .map(|second| indexed(second, &processes, &[0, 1]))
        .collect();

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(60), &samples, &|| {
            Ok(60 * SECOND)
        })
        .unwrap();
    drop(store);

    let bytes = saved_at(&scratch.0, 59 * SECOND + 7);
    assert_eq!(bytes.len(), 16 + 59 * (48 + 12) + entries);
}

#[test]
fn a_list_read_again_with_the_same_rows_is_written_once() {
    // Goal: a list read again adds no rows. Method: hold the same rows in the buffers of two scans
    // and count the copies in the minute.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut first = Vec::with_capacity(128);
    let mut again = Vec::with_capacity(128);
    let processes = [
        observation(PROCESS, MARKER, &mut first),
        observation(PROCESS, MARKER, &mut again),
    ];
    let samples = [(1, &[0]), (2, &[1])].map(|(second, index)| indexed(second, &processes, index));

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(3), &samples, &|| {
            Ok(3 * SECOND)
        })
        .unwrap();
    drop(store);

    let bytes = saved_at(&scratch.0, 2 * SECOND + 7);
    assert_eq!(copies(&bytes, MARKER), 1);
}

#[test]
fn a_scan_that_holds_its_own_table_keeps_what_the_one_before_it_held() {
    // Goal: a second costs a minute what changed in it, whether or not its scans share a table.
    // Method: hold one process in the tables of two scans and count the minute's bytes, a header
    // and a step a tick beside one entry.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut first = Vec::with_capacity(128);
    let mut again = Vec::with_capacity(128);
    let tables = [&mut first, &mut again].map(|rows| [observation(PROCESS, MARKER, rows)]);
    let entry = 25 + 24 + 4 + tables[0][0].rows.len();
    let samples = [(1, &tables[0]), (2, &tables[1])]
        .map(|(second, processes)| indexed(second, processes, &[0]).sample);

    store
        .save_minute(&store.enroll().unwrap(), &at(3), &samples)
        .unwrap();
    drop(store);

    let bytes = saved_at(&scratch.0, 2 * SECOND + 7);
    assert_eq!(bytes.len(), 16 + 2 * (48 + 12) + entry);
}

#[test]
fn a_list_read_again_keeps_the_coverage_of_its_own_scan() {
    // Goal: a scan that missed some numbers never reads back as one that missed none, though it
    // found the same rows. Method: miss one number in the second of two scans.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut first = Vec::with_capacity(128);
    let mut again = Vec::with_capacity(128);
    let whole = [observation(PROCESS, MARKER, &mut first)];
    let mut short = [observation(PROCESS, MARKER, &mut again)];
    short[0].coverage.listed += 1;
    short[0].coverage.missed += 1;
    let samples = [(1, &whole), (2, &short)]
        .map(|(second, processes)| indexed(second, processes, &[0]).sample);

    store
        .save_minute(&store.enroll().unwrap(), &at(3), &samples)
        .unwrap();

    let coverages = samples.map(|sample| {
        store
            .lookup_interval(&at(3), sample.place, PROCESS, sample.sampled_ns, |_, _| ())
            .unwrap()
            .coverage
    });
    assert_eq!(coverages, [whole[0].coverage, short[0].coverage]);
}

#[test]
fn a_tick_of_no_process_refuses_the_whole_minute() {
    // Goal: a tick holds a process at least. Method: count none in the last tick and end the
    // minute there.
    refuses(save_returning, |bytes| {
        put(bytes, FIRST_STEP + 4, &[0]);
        bytes.truncate(bytes.len() - FIRST_STEP);
    });
}

#[test]
fn a_list_no_entry_wrote_refuses_the_whole_minute() {
    // Goal: an entry names only a list before it. Method: name one far past the last.
    refuses(save_returning, |bytes| put(bytes, LAST_ENTRY, &[u32::MAX]));
}

#[test]
fn an_entry_that_miscounts_its_list_refuses_the_whole_minute() {
    // Goal: a list holds the rows its entries count. Method: count none in the last entry, which
    // a scan could report, although the list it names has one.
    refuses(save_returning, |bytes| put(bytes, LAST_STEP + 5, &[0]));
}

#[test]
fn an_entry_for_a_process_the_tick_keeps_refuses_the_whole_minute() {
    // Goal: a tick holds one list of a process. Method: name the list of the process the next
    // step keeps.
    refuses(save_returning, |bytes| put(bytes, LAST_ENTRY, &[1]));
}

#[test]
fn a_step_that_keeps_a_process_beside_its_new_list_refuses_the_whole_minute() {
    // Goal: the same, where the step before the entry is wrong. Method: keep the process that
    // returns instead of passing it, and drop the step that keeps the other.
    refuses(save_returning, |bytes| {
        put(bytes, FIRST_STEP, &[0, 1, 1]);
        bytes.truncate(bytes.len() - LAST_STEP);
    });
}

macro_rules! refused_steps {
    ($($name:ident, $step:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a tick keeps only what the tick before it held, and its steps end and hold as
            // many processes as it counts. Method: put this for the last step.
            refuses(save_returning, |bytes| put(bytes, LAST_STEP, &$step));
        }
    )*};
}

refused_steps! {
    a_step_that_keeps_one_past_the_tick_before_refuses_the_whole_minute, [1, 1, 0];
    a_step_that_passes_more_than_the_tick_before_held_refuses_the_whole_minute, [u32::MAX, 1, 0];
    a_step_that_holds_nothing_refuses_the_whole_minute, [0, 0, 0];
    a_step_that_adds_more_than_the_tick_has_left_refuses_the_whole_minute, [0, 0, 2];
    a_step_of_counts_that_overflow_together_refuses_the_whole_minute, [0, u32::MAX, u32::MAX];
}

const PIDS: usize = 6;
const LISTS: usize = 3;

/// The processes a tick holds, each under one of its lists. Most stay from tick to tick under the
/// same list, and every other tick holds them in another order.
fn random_tick(random: &mut Random, tick: usize) -> Vec<u32> {
    let mut held = Vec::with_capacity(PIDS);
    for pid in 0..PIDS {
        if pid == 0 || random.below(4) > 0 {
            let changed = usize::from(random.below(5) == 0);
            let list = pid * LISTS + changed * random.below(LISTS);
            held.push(u32::try_from(list).unwrap());
        }
    }
    let turn = random.below(held.len()) * (tick % 2);
    held.rotate_left(turn);

    held
}

fn random_process(list: usize) -> (ProcessIdentity, Vec<u8>) {
    let identity = ProcessIdentity {
        pid: i32::try_from(100 + list / LISTS).unwrap(),
        unique_id: u64::try_from(200 + list / LISTS).unwrap(),
        ..PROCESS
    };

    (identity, format!("/fictional/{list}").into_bytes())
}

fn check_ticks(store: &mut Store, now: u64, ticks: &[Vec<u32>], from: usize) {
    for (index, held) in ticks.iter().enumerate().skip(from) {
        let tick = u64::try_from(index).unwrap() + 2;
        for &list in held {
            let (identity, path) = random_process(usize::try_from(list).unwrap());
            let found = paths(store, now, tick, identity);
            assert_eq!(found, [path], "tick {tick}, list {list}");
        }
    }
}

#[test]
fn every_tick_reads_back_the_processes_it_held_in_any_order() {
    // Goal: whatever comes, goes, changes or moves between two ticks, each reads back what it
    // held. Method: fill 59 ticks from a fixed seed, save them and look up every process at every
    // tick, then do so for the ticks left once retention cut the minute in half.
    let mut random = Random(346);
    let ticks: Vec<_> = (0..59).map(|tick| random_tick(&mut random, tick)).collect();
    let mut rows: Vec<_> = (0..PIDS * LISTS).map(|_| Vec::with_capacity(128)).collect();
    let processes: Vec<_> = rows
        .iter_mut()
        .enumerate()
        .map(|(list, rows)| {
            let (identity, path) = random_process(list);
            observation(identity, &path, rows)
        })
        .collect();
    let samples: Vec<_> = (1..)
        .zip(&ticks)
        .map(|(second, held)| indexed(second, &processes, held))
        .collect();
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(60), &samples, &|| {
            Ok(60 * SECOND)
        })
        .unwrap();

    check_ticks(&mut store, 60, &ticks, 0);
    let period = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&at(90), period).unwrap();
    check_ticks(&mut store, 90, &ticks, 30);
}
