//! Saves that rest between their steps, so that no second pays for all of them.

use super::*;

/// Longer than anything here waits for a save, so a rest that fails to end early fails the test.
const LONG: Duration = PAUSE_MAX;
const MOMENT: Duration = Duration::from_millis(1);

/// The writers of both sources of a recorder. Dropping either ends the rests of both, so a test
/// keeps the two.
struct Pair {
    files: Writer,
    network: Writer,
    clock: Arc<AtomicU64>,
    /// Told once by each save that waits for the other.
    waiting: Receiver<()>,
}

impl Pair {
    /// Saves rest twice `half` between steps.
    fn new(name: &str, half: Duration) -> Self {
        let root = scratch::directory().join(format!("spread-{name}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let choices = Choices {
            files: true,
            network: true,
        };
        let control = Arc::new(Control::with_lifetime(choices, Lifetime::Settings));
        let (ready, waiting) = sync_channel(2);
        let saves = Arc::new(Saves {
            waiting: Some(ready),
            ..Saves::default()
        });
        saves.spread(half);
        let clock = Arc::new(AtomicU64::new(at(20).continuous_ns));

        let [files, network] = [Source::Files, Source::Network].map(|source| {
            let store = Store::start_minutes(&root, source, 1, &at(1)).unwrap();
            let destination = Destination {
                enrollment: store.enroll_minutes().unwrap(),
                store,
                next: 0,
            };
            let (control, saves) = (Arc::clone(&control), Arc::clone(&saves));
            let clock = Arc::clone(&clock);
            let now = move || Some(clock.load(Ordering::Acquire));
            Writer::start(destination, control, saves, SECOND_NS, now).unwrap()
        });

        Self {
            files,
            network,
            clock,
            waiting,
        }
    }

    /// The writers during the first half rest of a save of files, which lasts until something
    /// ends it.
    fn resting(name: &str) -> Self {
        let mut pair = Self::new(name, LONG);
        offer(&mut pair.files, 2);
        pair.save_until_rest();

        pair
    }

    fn save_until_rest(&mut self) {
        self.files.start_save(&at(20)).unwrap();
        let start = Instant::now();
        while self.rested() == 0 {
            assert!(start.elapsed() < LONG);
            thread::sleep(MOMENT);
        }
    }

    /// Ends the half rest under way. Any after it lasts a moment.
    fn end_half(&self) {
        self.files.queue.saves.spread(MOMENT);
    }

    /// The half rests the saves of both sources began.
    fn rested(&self) -> usize {
        self.files.queue.saves.rested.load(Ordering::Acquire)
    }

    fn crowded(&self) -> bool {
        self.files.queue.crowded.load(Ordering::Acquire)
    }
}

fn offer(writer: &mut Writer, second: u64) {
    let mut bytes = shared_file();
    writer.offer(&mut [tick(second, 0..bytes.len())], &mut bytes, 0);
}

/// Offers a tick of `count` processes that hold nothing.
fn offer_many(writer: &mut Writer, second: u64, count: usize) {
    let mut rows: Vec<_> = (1_i32..)
        .take(count)
        .map(|pid| {
            let mut row = tick(second, 0..0);
            row.identity.pid = pid;
            row.identity.unique_id = pid.unsigned_abs().into();
            row.files.count = 0;
            row.result = Ok(Coverage::default());
            row
        })
        .collect();
    writer.offer(&mut rows, &mut Vec::new(), 0);
}

/// Waits for a save's reply without ending its rests, as the scanner's polls do.
fn reply(writer: &Writer) -> Reply {
    writer.replies.recv_timeout(2 * WAIT).unwrap()
}

#[test]
fn a_save_rests_between_its_steps() {
    // Goal: no second pays for two steps. Method: save one source and count the halves of the two
    // rests between its three steps.
    let mut pair = Pair::new("one-source", MOMENT);
    offer(&mut pair.files, 2);

    pair.files.start_save(&at(20)).unwrap();

    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 2 * 2);
}

#[test]
fn a_save_that_waited_for_the_other_rests_before_its_first_step_too() {
    // Goal: no second pays for the last step of one save and the first of the next. Method: hold
    // the turn until both writers wait for it, and count the halves of three rests for each.
    let mut pair = Pair::new("both-sources", MOMENT);
    let saves = Arc::clone(&pair.files.queue.saves);
    let turn = saves.begin(|| Ok(())).unwrap();
    for writer in [&mut pair.files, &mut pair.network] {
        offer(writer, 2);
        writer.start_save(&at(20)).unwrap();
        pair.waiting.recv_timeout(WAIT).unwrap();
    }

    drop(turn);

    assert_eq!([&pair.files, &pair.network].map(reply), [Ok(()), Ok(())]);
    assert_eq!(pair.rested(), 2 * 2 * 3);
}

#[test]
fn a_wait_for_a_resting_save_ends_its_rests() {
    // Goal: the end of a recording never waits for a rest. Method: wait for a save whose rests
    // outlast the wait.
    let mut pair = Pair::resting("finish");

    assert_eq!(pair.files.finish_save(), Ok(()));
}

#[test]
fn a_stop_ends_a_resting_save() {
    // Goal: a stop is answered after the save it follows. Method: stop with no wait for the save,
    // whose rests outlast the wait for the stop.
    let mut pair = Pair::resting("stop");

    let stop = pair.files.stop(&at(20));

    assert_eq!(pair.files.stopped(stop), Ok(()));
}

#[test]
fn a_withdrawal_ends_a_resting_save() {
    // Goal: withdrawn rows are deleted at once. Method: withdraw during a save whose rests outlast
    // the wait for the deletion.
    let mut pair = Pair::resting("withdraw");

    assert_eq!(pair.files.revoke(), Ok(()));
}

#[test]
fn a_close_ends_a_resting_save() {
    // Goal: a writer closes in time. Method: drop one during a save whose rests outlast the wait
    // for its end, after which a writer still busy loses its permission.
    let pair = Pair::resting("close");
    let control = Arc::clone(&pair.files.queue.control);

    drop(pair.files);

    assert!(control.choices().enabled(Source::Files));
}

#[test]
fn a_rest_ends_once_the_scanner_begins_its_last_slot() {
    // Goal: a rest never costs a tick. Method: during the first half rest, offer the ticks that
    // fill three slots and one more, and count the halves the save takes.
    let mut pair = Pair::resting("last-slot");

    let crowded = [(); (SLOTS - 1) * buffer::TICKS + 1].map(|()| {
        offer(&mut pair.files, 3);
        pair.crowded()
    });
    pair.end_half();

    assert_eq!(crowded, [false, false, false, false, false, false, true]);
    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 1);
}

/// How many rows a writer still takes once a save of 60,000 rests.
const ROOM: usize = pending::ROWS - 60_000;

/// The writers during the first half rest of a save of 60,000 rows of files.
fn resting_full(name: &str) -> Pair {
    let mut pair = Pair::new(name, LONG);
    for second in 2..7 {
        offer_many(&mut pair.files, second, 12_000);
        drop(pair.files.pause());
    }
    pair.save_until_rest();

    pair
}

#[test]
fn a_rest_ends_once_another_tick_would_find_no_room_for_its_rows() {
    // Goal: a rest never costs a tick of many processes. Method: during the first half rest, offer
    // two ticks that share the room left, and count the halves the save takes.
    let mut pair = resting_full("last-rows");

    let crowded = [7, 8].map(|second| {
        offer_many(&mut pair.files, second, ROOM / 2);
        pair.crowded()
    });
    pair.end_half();

    assert_eq!(crowded, [false, true]);
    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 1);
    assert!(!pair.files.overflow);
}

#[test]
fn a_rest_ends_once_a_tick_found_no_room() {
    // Goal: one lost tick is not followed by another. Method: during the first half rest, offer a
    // small tick that leaves room for its like, then one larger than the room.
    let mut pair = resting_full("lost-tick");

    let crowded = [1, ROOM].map(|count| {
        offer_many(&mut pair.files, 7, count);
        pair.crowded()
    });
    pair.end_half();

    assert_eq!(crowded, [false, true]);
    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 1);
}

#[test]
fn a_rest_ends_once_the_permission_is_gone() {
    // Goal: rows nobody may keep are not held for a rest. Method: during the first half rest,
    // withdraw the source the way a tick finds it withdrawn, where nobody waits for the save.
    let pair = Pair::resting("permission-gone");

    pair.files.queue.control.revoke(Source::Files);
    pair.end_half();

    assert!(reply(&pair.files).is_err());
    assert_eq!(pair.rested(), 1);
}

/// The second in which the tick of second 2 expires.
const EXPIRES: u64 = 2 + HISTORY_SECONDS_MAX;

#[test]
fn a_rest_ends_once_the_oldest_tick_expired() {
    // Goal: a Mac that slept through a rest lets go of what expired meanwhile. Method: during the
    // first half rest of a save of two ticks, move the clock to where the first expires.
    let mut pair = Pair::new("tick-expired", LONG);
    offer(&mut pair.files, 2);
    offer(&mut pair.files, 3);
    pair.save_until_rest();

    let expires_ns = at(EXPIRES).continuous_ns;
    pair.clock.store(expires_ns, Ordering::Release);
    pair.end_half();

    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 1);
}

#[test]
fn a_save_rests_while_its_oldest_tick_is_kept() {
    // Goal: only an expired tick ends a rest. Method: save at the last moment the tick is kept.
    let mut pair = Pair::new("tick-kept", MOMENT);
    let kept_ns = at(EXPIRES).continuous_ns - 1;
    pair.clock.store(kept_ns, Ordering::Release);
    offer(&mut pair.files, 2);

    pair.files.start_save(&at(20)).unwrap();

    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 2 * 2);
}

#[test]
fn a_save_leaves_the_scanner_every_slot_as_it_ends() {
    // Goal: ticks that filled the slots during a save cost the next one nothing. Method: fill them
    // while a save rests, wait for it, and offer another tick at once.
    let mut pair = Pair::resting("free-slots");
    for _ in 0..SLOTS * buffer::TICKS {
        offer(&mut pair.files, 3);
    }

    pair.files.finish_save().unwrap();
    offer(&mut pair.files, 4);

    assert!(!pair.files.overflow);
}

#[test]
fn a_save_of_two_minutes_rests_as_often_as_one_of_one() {
    // Goal: a save that writes many minutes or repeats a step still ends soon. Method: save a tick
    // of each of two minutes, and count the halves of the first one's two rests.
    let mut pair = Pair::new("two-minutes", MOMENT);
    pair.clock.store(at(80).continuous_ns, Ordering::Release);
    offer(&mut pair.files, 2);
    offer(&mut pair.files, 62);

    pair.files.start_save(&at(80)).unwrap();

    assert_eq!(reply(&pair.files), Ok(()));
    assert_eq!(pair.rested(), 2 * 2);
}

#[test]
fn a_short_retention_leaves_no_time_to_rest() {
    // Goal: a tick kept for less than the trial goes as it expires, which a resting writer cannot
    // see to. Method: save under a grant of one minute, with rests that outlast the wait.
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let (_, mut files, _) = waiting_writer("short-retention", clock);
    files.queue.saves.spread(LONG);
    offer(&mut files, 2);

    files.start_save(&at(6)).unwrap();

    assert_eq!(reply(&files), Ok(()));
}
