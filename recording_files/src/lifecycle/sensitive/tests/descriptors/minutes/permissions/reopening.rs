use super::*;
use crate::directory::{Directory, tests::Scratch};
use crate::lifecycle::sensitive::descriptors::Checked;
use crate::retention::ClockReading;
use std::path::PathBuf;

const KEPT: u64 = 90;

/// An archive of three minutes that its writer closed, and what that writer checked.
struct Closed {
    scratch: Scratch,
    parent: Directory,
    checked: Checked,
}

impl Closed {
    fn new() -> Self {
        let (scratch, parent) = root();
        named_recording(&scratch.0, "recording");
        let checked = Checked::default();
        Store::enable_in(&parent, Source::Files, &at(1), RetentionPeriod::DEFAULT).unwrap();
        let closed = Self {
            scratch,
            parent,
            checked,
        };
        let mut store = closed.reopen(1).unwrap();
        for second in [KEPT, 150, 210] {
            save_empty_list(&mut store, second).unwrap();
        }
        closed
    }

    fn reopen(&self, second: u64) -> Result<Store, Error> {
        let period = RetentionPeriod::DEFAULT;
        let now = at(second);
        Store::reopen_in(&self.parent, Source::Files, &now, period, &self.checked)
            .map(Option::unwrap)
    }

    fn kept(&self) -> PathBuf {
        let name = (KEPT * SECOND).to_string();
        self.scratch.0.join("trial-paths").join(name)
    }

    fn damage(&self) {
        let mut bytes = std::fs::read(self.kept()).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(self.kept(), bytes).unwrap();
    }

    fn grant(&self) -> u128 {
        let bytes = std::fs::read(self.kept()).unwrap();
        u128::from_le_bytes(bytes[17..33].try_into().unwrap())
    }

    fn remembers_the_kept_minute(&self) -> bool {
        let file = self.kept().metadata().unwrap();
        self.checked.holds(KEPT * SECOND, self.grant(), &file)
    }
}

#[test]
fn a_writer_remembers_the_minutes_it_sealed() {
    // Goal: the opening after a writer's first need not read what that writer wrote.
    // Method: seal three minutes, close the archive, and ask for one as it is on the disk.
    let closed = Closed::new();

    assert!(closed.remembers_the_kept_minute());
}

#[test]
fn an_opening_remembers_the_minutes_it_read() {
    // Goal: only the first opening after the recorder starts reads a whole history.
    // Method: open an archive another program wrote, which leaves nothing remembered.
    let mut closed = Closed::new();
    closed.checked = Checked::default();

    drop(closed.reopen(211).unwrap());

    assert!(closed.remembers_the_kept_minute());
}

#[test]
fn a_withdrawal_forgets_every_minute() {
    // Goal: nothing of a withdrawn choice stays, in memory either.
    // Method: revoke through a writer that remembers three minutes.
    let closed = Closed::new();
    let file = closed.kept().metadata().unwrap();
    let grant = closed.grant();

    closed.reopen(211).unwrap().revoke().unwrap();

    assert!(!closed.checked.holds(KEPT * SECOND, grant, &file));
    assert!(!closed.kept().exists());
}

#[test]
fn a_reopening_reads_again_a_minute_that_changed_since_its_check() {
    // Goal: what an earlier opening checked never hides later damage.
    // Method: damage a kept minute between two openings that share their checks.
    let closed = Closed::new();
    closed.damage();

    let reopened = closed.reopen(211);

    assert!(matches!(reopened, Err(Error::PendingDeletion)));
    assert!(!closed.kept().exists());
}

#[test]
fn a_reopening_does_not_read_a_minute_that_is_as_it_was_when_checked() {
    // Goal: reopening a full history costs a look at each file, not a read of it.
    // Method: damage a kept minute and call it checked as it is now, so only reading it could tell.
    let closed = Closed::new();
    let grant = closed.grant();
    closed.damage();
    let damaged = closed.kept().metadata().unwrap();
    closed.checked.note(KEPT * SECOND, grant, &damaged);

    let reopened = closed.reopen(211);

    assert!(reopened.is_ok());
    assert!(closed.kept().exists());
}

#[test]
fn a_reopening_reads_a_minute_that_was_checked_under_another_grant() {
    // Goal: a file left from a withdrawn choice never passes for one of the next choice.
    // Method: as above, with the damaged minute checked under a grant that is not this one.
    let closed = Closed::new();
    let other = closed.grant() ^ 1;
    closed.damage();
    let damaged = closed.kept().metadata().unwrap();
    closed.checked.note(KEPT * SECOND, other, &damaged);

    let reopened = closed.reopen(211);

    assert!(matches!(reopened, Err(Error::PendingDeletion)));
}

#[test]
fn a_reopening_still_removes_the_expired_lists_of_a_minute_checked_before() {
    // Goal: a remembered check never keeps a list past its time.
    // Method: check a minute of two ticks, then reopen once the cut has passed only the first.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::from_seconds(60).unwrap();
    let checked = Checked::default();
    Store::enable_in(&parent, Source::Files, &at(1), period).unwrap();
    let reopen = |now: &ClockReading| {
        Store::reopen_in(&parent, Source::Files, now, period, &checked)
            .unwrap()
            .unwrap()
    };
    let mut store = reopen(&at(1));
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);

    let mut reopened = reopen(&cutoff());

    // A lookup refuses a minute that still holds an expired list.
    let found = reopened.lookup_interval(&cutoff(), LATER, PROCESS, 3 * SECOND, |_, _| {});
    assert_eq!(found.map(|reading| reading.count), Ok(1));
}
