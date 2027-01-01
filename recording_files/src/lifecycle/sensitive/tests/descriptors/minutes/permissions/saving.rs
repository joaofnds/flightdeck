//! A process card read at the moment the recorder saves, on which nothing makes either wait.
use super::*;
use crate::directory::{Directory, tests::Scratch};
use crate::lifecycle::sensitive::descriptors::Witness;
use crate::lifecycle::sensitive::descriptors::minutes::Reading;
use crate::retention::ClockReading;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::OpenOptionsExt;

/// A clock that reads five seconds, lets the recorder do `step` a second later, and reads seven
/// from then on.
fn clock_before(step: impl Fn()) -> impl Fn() -> std::io::Result<ClockReading> {
    let done = Cell::new(false);
    move || {
        if done.replace(true) {
            return Ok(at(7));
        }
        step();
        Ok(at(5))
    }
}

/// The installed app's history of one saved pair, and the recorder that goes on saving it.
fn saved() -> (Scratch, History, RefCell<Store>) {
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let mut store = start(&parent, Source::Files, RetentionPeriod::DEFAULT);
    save_pair(&mut store, &at(4)).unwrap();
    (scratch, history, RefCell::new(store))
}

/// What `read` answers from before the recorder renews its access record nine times until after
/// it, where the first renewal shortens a minute, six later ones delete one, and second 12 stays.
fn read_through_deletions<T>(mut store: Store, read: impl Fn() -> T) -> Vec<T> {
    let mut answers = vec![read()];

    let recorder = std::thread::spawn(move || {
        for second in 62..=70 {
            store.maintain(&at(second), minute()).unwrap();
        }
    });
    while !recorder.is_finished() {
        answers.push(read());
    }

    recorder.join().unwrap();
    answers
}

/// The installed app's history, kept for a minute, whose oldest seconds those renewals delete.
fn expiring() -> (Scratch, History, Store) {
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let mut store = start(&parent, Source::Files, minute());
    fill(&mut store);
    (scratch, history, store)
}

/// As above, for the history of a controlled trial.
fn trial_expiring() -> (Scratch, History, Store) {
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    store.maintain(&at(2), minute()).unwrap();
    fill(&mut store);
    (scratch, history, store)
}

fn minute() -> RetentionPeriod {
    RetentionPeriod::from_seconds(60).unwrap()
}

fn fill(store: &mut Store) {
    save_pair(store, &at(4)).unwrap();
    for second in 5..=12 {
        save_empty_list(store, second).unwrap();
    }
}

const TWELFTH: Place = Place {
    tick: 12,
    wall_ns: 10_012 * SECOND,
    ..PLACE
};

#[test]
fn a_save_during_a_lookup_leaves_the_card_its_files() {
    // Goal: a card opened as the recorder saves shows what was saved before.
    // Method: save right after the lookup reads the clock.
    let (_scratch, history, store) = saved();
    let clock = clock_before(|| save_empty_list(&mut store.borrow_mut(), 6).unwrap());

    let found = history.lookup(Source::Files, clock, PLACE, PROCESS, SECOND, |_, _| {});

    assert_eq!(found.unwrap().unwrap().0.count, 1);
}

#[test]
fn a_record_renewed_during_a_lookup_leaves_the_card_its_files() {
    // Goal: as above, where the recorder renews its access record and has nothing to save.
    // Method: renew it right after the lookup reads the clock.
    let (_scratch, history, store) = saved();
    let renew = || {
        let mut store = store.borrow_mut();
        store.maintain(&at(6), RetentionPeriod::DEFAULT).unwrap();
    };

    let found = history.lookup(
        Source::Files,
        clock_before(renew),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| {},
    );

    assert_eq!(found.unwrap().unwrap().0.count, 1);
}

#[test]
fn a_save_while_the_card_takes_the_files_leaves_it_all_of_them() {
    // Goal and method as above, with the save as the card is given its first file.
    let (_scratch, history, store) = saved();
    let mut taken = 0;

    let found = history.lookup(
        Source::Files,
        || Ok(at(7)),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| {
            save_empty_list(&mut store.borrow_mut(), 6).unwrap();
            taken += 1;
        },
    );

    assert_eq!(found.unwrap().unwrap().0.count, 1);
    assert_eq!(taken, 1);
}

#[test]
fn a_save_during_a_check_keeps_the_card_open() {
    // Goal: a card on the screen keeps its files as the recorder saves.
    // Method: save right after the check reads the clock.
    let (_scratch, history, store) = saved();
    let (_, held) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();
    let clock = clock_before(|| save_empty_list(&mut store.borrow_mut(), 6).unwrap());

    assert_eq!(held.check(FIRST, clock), Ok(()));
}

#[test]
fn a_card_opens_at_every_moment_of_a_deletion() {
    // Goal: a second still kept can be opened while the recorder deletes the expired ones.
    // Method: look it up without a pause through all the deletions.
    let (_scratch, history, store) = expiring();

    assert_eq!(first_wrong_opening(&history, store), None);
}

#[test]
fn a_trials_card_opens_at_every_moment_of_a_deletion() {
    // Goal and method as above, for the history of a controlled trial.
    let (_scratch, history, store) = trial_expiring();

    assert_eq!(first_wrong_opening(&history, store), None);
}

fn first_wrong_opening(history: &History, store: Store) -> Option<Result<u64, Error>> {
    read_through_deletions(store, || {
        twelfth(history).map(|found| found.unwrap().0.interval.first_ns)
    })
    .into_iter()
    .find(|answer| *answer != Ok(12 * SECOND))
}

#[test]
fn a_card_stays_open_at_every_moment_of_a_deletion() {
    // Goal: as above, for a card that was opened before the deletions.
    // Method: check it without a pause through all of them, as each drawing of it does.
    let (_scratch, history, store) = expiring();

    assert_eq!(first_refusal(&history, store), None);
}

#[test]
fn a_trials_card_stays_open_at_every_moment_of_a_deletion() {
    // Goal and method as above, for the history of a controlled trial.
    let (_scratch, history, store) = trial_expiring();

    assert_eq!(first_refusal(&history, store), None);
}

fn first_refusal(history: &History, store: Store) -> Option<Error> {
    let (reading, held) = twelfth(history).unwrap().unwrap();
    read_through_deletions(store, || held.check(reading.interval, || Ok(at(70))))
        .into_iter()
        .find_map(Result::err)
}

fn twelfth(history: &History) -> Result<Option<(Reading, Witness)>, Error> {
    history.lookup(
        Source::Files,
        || Ok(at(70)),
        TWELFTH,
        PROCESS,
        12 * SECOND,
        |_, _| {},
    )
}

#[test]
fn a_deletion_that_ends_during_a_lookup_leaves_the_card_its_files() {
    // Goal: a card opened while the recorder deletes an expired minute shows what is still kept.
    // Method: leave a file the archive does not know, and remove it once the lookup has begun
    // again.
    let (scratch, history, _store) = saved();
    let leftover = scratch.0.join("trial-paths/leftover");
    std::fs::write(&leftover, []).unwrap();
    let reads = Cell::new(0);
    let clock = || {
        reads.set(reads.get() + 1);
        if reads.get() == 2 {
            std::fs::remove_file(&leftover)?;
        }
        Ok(at(7))
    };

    let found = history.lookup(Source::Files, clock, PLACE, PROCESS, SECOND, |_, _| {});

    assert_eq!(found.unwrap().unwrap().0.count, 1);
}

#[test]
fn a_batch_the_recorder_is_about_to_write_leaves_the_card_its_files() {
    // Goal: a card neither closes at the start of a save nor takes the lock the recorder is about
    // to, which would make the save fail.
    // Method: leave the staging file as macOS first shows it, empty and not yet locked.
    let (scratch, history, _store) = saved();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(scratch.0.join("trial-paths/pending"))
        .unwrap();

    let found = history.lookup(
        Source::Files,
        || Ok(at(7)),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| {},
    );

    let (reading, held) = found.unwrap().unwrap();
    assert_eq!(reading.count, 1);
    assert_eq!(held.check(FIRST, || Ok(at(7))), Ok(()));
}

#[test]
fn a_permission_withdrawn_during_a_lookup_shows_no_file() {
    // Goal: reading again never brings back a history the user turned off.
    // Method: withdraw the permission right after the lookup reads the clock.
    let (scratch, history, _store) = saved();
    let withdraw = || {
        let parent = Directory::open(&scratch.0).unwrap();
        let disabled = Store::disable_in(&parent, Source::Files);
        assert_eq!(disabled, Err(Error::PendingDeletion));
    };

    let found = history.lookup(
        Source::Files,
        clock_before(withdraw),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| panic!("a withdrawn file was shown"),
    );

    assert!(matches!(found, Err(Error::Denied)));
}

#[test]
fn an_offer_made_before_a_save_stands_after_it() {
    // Goal: a click on Reveal shows the files although the recorder saved since the card offered
    // them.
    // Method: read the card before and after a save, and after the choice was made anew.
    let (scratch, history, store) = saved();
    let offer = |second| {
        history
            .lookup(
                Source::Files,
                || Ok(at(second)),
                PLACE,
                PROCESS,
                SECOND,
                |_, _| {},
            )
            .unwrap()
            .unwrap()
            .1
    };
    let offered = offer(5);

    save_empty_list(&mut store.borrow_mut(), 6).unwrap();
    assert!(offered.same_grant(&offer(7)));

    drop(store);
    let parent = Directory::open(&scratch.0).unwrap();
    Store::disable_in(&parent, Source::Files).unwrap();
    let mut store = start(&parent, Source::Files, RetentionPeriod::DEFAULT);
    save_pair(&mut store, &at(8)).unwrap();
    assert!(!offered.same_grant(&offer(9)));
}
