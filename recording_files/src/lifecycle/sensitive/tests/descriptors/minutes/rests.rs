//! What a save leaves on disk while its caller rests between two steps.

use super::*;
use crate::lifecycle::sensitive::descriptors::minutes::Caller;
use std::cell::RefCell;
use std::path::Path;

/// Runs `at_rest` at each rest, with the number of rests before it and the clock. Counts the
/// minutes the archive at `parent` holds, any it is still writing included, at each rest and at
/// each look at the clock.
struct Resting<'a, F> {
    parent: &'a Path,
    at_rest: F,
    clock_ns: Cell<u64>,
    rests: RefCell<Vec<usize>>,
    looks: RefCell<Vec<usize>>,
}

impl<F: Fn(usize, &Cell<u64>)> Caller for Resting<'_, F> {
    fn now(&self) -> Result<u64, Error> {
        self.looks.borrow_mut().push(minutes(self.parent));
        Ok(self.clock_ns.get())
    }

    fn rest(&self) {
        let mut rests = self.rests.borrow_mut();
        (self.at_rest)(rests.len(), &self.clock_ns);
        rests.push(minutes(self.parent));
    }
}

/// The minutes the archive of files holds, and any it is still writing.
fn minutes(parent: &Path) -> usize {
    let entries = std::fs::read_dir(parent.join("trial-paths")).unwrap();
    entries
        .filter(|entry| entry.as_ref().unwrap().file_name() != "access")
        .count()
}

/// How a save of one observation ended, and the minutes on disk at each of its rests and looks at
/// the clock.
struct Saved {
    result: Result<(), Error>,
    rests: Vec<usize>,
    looks: Vec<usize>,
}

fn save(store: &mut Store, parent: &Path, at_rest: impl Fn(usize, &Cell<u64>)) -> Saved {
    let resting = Resting {
        parent,
        at_rest,
        clock_ns: Cell::new(4 * SECOND),
        rests: RefCell::default(),
        looks: RefCell::default(),
    };
    let mut bytes = Vec::with_capacity(128);
    let processes = [observation(PROCESS, SHARED, &mut bytes)];
    let samples = [Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    }];
    let grant = store.enroll_minutes().unwrap();

    let result = store.save_minute_checked(&grant, &at(4), &samples, &resting);

    Saved {
        result,
        rests: resting.rests.into_inner(),
        looks: resting.looks.into_inner(),
    }
}

#[test]
fn a_save_rests_twice_before_any_of_the_minute_is_on_disk() {
    // Goal: a save can be spread over three seconds, and a stop in either rest leaves no part of a
    // minute. Method: count the archive's minutes at each rest and after the save.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();

    let saved = save(&mut store, &scratch.0, |_, _| {});

    assert_eq!(saved.result, Ok(()));
    assert_eq!(saved.rests, [0, 0]);
    assert_eq!(minutes(&scratch.0), 1);
}

/// Withdraws the permission at rest `number` of a save, and checks that no row reaches the disk.
fn withdraw_at_rest(number: usize) {
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let withdrawal = store.withdrawal().unwrap();

    let saved = save(&mut store, &scratch.0, |before, _| {
        if before == number {
            withdrawal.withdraw().unwrap();
        }
    });

    assert_eq!(saved.result, Err(Error::Denied));
    assert!(
        saved.looks.iter().all(|&found| found == 0),
        "{:?}",
        saved.looks
    );
    assert_eq!(minutes(&scratch.0), 0);
}

#[test]
fn a_withdrawal_in_the_first_rest_writes_nothing() {
    // Goal: a rest widens no window for private rows, even in the file a save stages. Method:
    // withdraw before the minute is written out.
    withdraw_at_rest(0);
}

#[test]
fn a_withdrawal_in_the_second_rest_writes_nothing() {
    // Goal: as above. Method: withdraw once the minute is written out and not yet compressed.
    withdraw_at_rest(1);
}

#[test]
fn rows_that_expire_in_a_rest_never_reach_the_disk() {
    // Goal: a rest widens no window for expired rows either. Method: keep a minute, sleep past it
    // at rest, and look at the archive as the save next reads the clock.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    store
        .maintain(&at(1), RetentionPeriod::from_seconds(60).unwrap())
        .unwrap();

    let saved = save(&mut store, &scratch.0, |_, clock_ns| {
        clock_ns.set(62 * SECOND);
    });

    assert_eq!(saved.result, Err(Error::Expired));
    assert_eq!(saved.looks, [0]);
}
