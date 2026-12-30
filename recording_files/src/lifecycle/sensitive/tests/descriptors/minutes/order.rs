use super::*;

const MINUTE: u64 = 60 * SECOND;

/// A scan inside `LATER`'s wall minute that found no open file.
fn scan(run: [u8; 16], tick: u64, sampled_ns: u64, interval: Interval) -> Sample<'static> {
    Sample {
        place: Place { run, tick, ..LATER },
        sampled_ns,
        interval,
        processes: &[Observation {
            identity: PROCESS,
            coverage: Coverage {
                listed: 0,
                denied: 0,
                missed: 0,
                unsupported: 0,
                truncated: false,
            },
            count: 0,
            rows: &[],
        }],
    }
}

/// An interval that starts `offset` past `LAST`'s end.
fn after_last(offset: u64) -> Interval {
    Interval {
        first_ns: LAST.last_ns + offset,
        last_ns: LAST.last_ns + 5,
    }
}

/// Saves `next` after a minute whose last scan has `LATER`'s tick and `LAST`'s interval.
fn save_after_last(next: Sample<'_>) -> Result<(), Error> {
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();

    store.save_minute(&store.enroll()?, &at(4), &[next])
}

#[test]
fn a_scan_that_starts_after_the_last_one_ended_is_saved() {
    // Take the next tick, sampled later, from the first instant after the last scan.
    let next = scan(LATER.run, 5, 3 * SECOND + 10, after_last(1));

    assert_eq!(save_after_last(next), Ok(()));
}

#[test]
fn a_scan_that_starts_as_the_last_one_ends_is_refused() {
    // Share one instant between two scans.
    let next = scan(LATER.run, 5, 3 * SECOND + 10, after_last(0));

    assert_eq!(save_after_last(next), Err(Error::Damaged));
}

#[test]
fn a_scan_of_the_second_already_saved_is_refused() {
    // Give a later tick the sampling time of the last scan.
    let next = scan(LATER.run, 5, 3 * SECOND, after_last(1));

    assert_eq!(save_after_last(next), Err(Error::Damaged));
}

#[test]
fn a_scan_of_the_tick_already_saved_is_refused() {
    // Give a scan sampled later the tick of the last one.
    let next = scan(LATER.run, LATER.tick, 3 * SECOND + 10, after_last(1));

    assert_eq!(save_after_last(next), Err(Error::Damaged));
}

#[test]
fn another_run_counts_its_ticks_from_the_start() {
    // Restart the recorder, so the next scan has an earlier tick.
    let next = scan([4; 16], 1, 3 * SECOND + 10, after_last(1));

    assert_eq!(save_after_last(next), Ok(()));
}

#[test]
fn scans_a_minute_apart_are_refused_as_one_minute() {
    // Hold the wall clock still while a minute passes, as setting it back can.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let samples = [(4, SECOND), (5, SECOND + MINUTE)].map(|(tick, sampled_ns)| {
        let interval = Interval {
            first_ns: sampled_ns,
            last_ns: sampled_ns,
        };
        scan(LATER.run, tick, sampled_ns, interval)
    });

    let saved = store.save_minute(&store.enroll().unwrap(), &at(62), &samples);

    assert_eq!(saved, Err(Error::Damaged));
}
